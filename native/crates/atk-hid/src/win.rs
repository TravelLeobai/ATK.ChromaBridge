//! Windows HID access: enumeration, capability probes and overlapped report I/O.
//!
//! Why hand-rolled instead of a C binding: the crate must build without a C
//! compiler configured for the build system, and the only thing this layer needs
//! is `CreateFileW` plus overlapped `ReadFile`/`WriteFile` plus the `HidP_*`
//! capability calls. That is a small enough surface to keep in Rust.
//!
//! Every HID top-level collection gets its own device interface path on
//! Windows, which is exactly what the ATK filter wants: the configuration
//! collection (`0xFF60:0x61`) appears as its own path, separate from the
//! keyboard collection that carries keystrokes. Opening the configuration path
//! therefore cannot swallow typing.

#![cfg(windows)]

use crate::error::TransportError;
use crate::transport::BatchWriteOutcome;
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetManufacturerString,
    HidD_GetPreparsedData, HidD_GetProductString, HidD_GetSerialNumberString,
    HidD_SetNumInputBuffers, HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS,
    PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{
    CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};

const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

/// `HID_CTL_CODE(1)` from `hidclass.h`. The user-mode header only exposes the
/// `HidD_*` convenience wrappers, not this IOCTL, but the report descriptor is
/// the authoritative statement of what a collection can do, so the diagnostics
/// tool asks for it directly.
const IOCTL_HID_GET_REPORT_DESCRIPTOR: u32 = (0x0B << 16) | (1 << 2) | 3;
/// `HID_CTL_CODE(2)`.
const IOCTL_HID_GET_PHYSICAL_DESCRIPTOR: u32 = (0x0B << 16) | (2 << 2) | 3;

/// One HID device interface path, with what Windows tells us about it.
#[derive(Debug, Clone)]
pub struct HidCandidate {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version_number: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub product: Option<String>,
    pub manufacturer: Option<String>,
    pub serial: Option<String>,
    pub input_report_len: u16,
    pub output_report_len: u16,
    pub feature_report_len: u16,
}

impl HidCandidate {
    pub fn summary(&self) -> String {
        format!(
            "{:04x}:{:04x} usage {:04x}:{:04x} in={} out={} {}",
            self.vendor_id,
            self.product_id,
            self.usage_page,
            self.usage,
            self.input_report_len,
            self.output_report_len,
            self.product.as_deref().unwrap_or("<no product string>")
        )
    }
}

fn wide_to_string(buffer: &[u16]) -> Option<String> {
    let length = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    if length == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..length]))
}

/// The `HidD_Get*String` family all share this shape and return a `u8` boolean.
type ReadStringFn = unsafe fn(HANDLE, *mut c_void, u32) -> u8;

fn read_string(handle: HANDLE, read: ReadStringFn) -> Option<String> {
    let mut buffer = [0u16; 128];
    // SAFETY: the buffer is 256 bytes and we pass its real byte length.
    let ok = unsafe {
        read(
            handle,
            buffer.as_mut_ptr() as *mut c_void,
            (buffer.len() * 2) as u32,
        )
    };
    if ok != 0 {
        wide_to_string(&buffer)
    } else {
        None
    }
}

pub struct Caps {
    pub usage_page: u16,
    pub usage: u16,
    pub input_len: u16,
    pub output_len: u16,
    pub feature_len: u16,
}

fn query_caps(handle: HANDLE) -> Option<Caps> {
    let mut preparsed = PHIDP_PREPARSED_DATA::default();
    // SAFETY: the standard HidD/HidP sequence; the preparsed buffer is freed
    // before returning on every path.
    unsafe {
        if HidD_GetPreparsedData(handle, &mut preparsed) == 0 {
            return None;
        }
        let mut caps = HIDP_CAPS::default();
        let status = HidP_GetCaps(preparsed, &mut caps);
        let _ = HidD_FreePreparsedData(preparsed);
        if status != HIDP_STATUS_SUCCESS {
            return None;
        }
        Some(Caps {
            usage_page: caps.UsagePage,
            usage: caps.Usage,
            input_len: caps.InputReportByteLength,
            output_len: caps.OutputReportByteLength,
            feature_len: caps.FeatureReportByteLength,
        })
    }
}

fn open_path(path: &str) -> Result<HANDLE, TransportError> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_OVERLAPPED),
            None,
        )
    };
    handle.map_err(|error| TransportError::Os(format!("CreateFileW: {error}")))
}

/// Enumerate every HID top-level collection Windows currently exposes.
///
/// A failure to open one path is not fatal: the device is still reported, with
/// zeroed report lengths, so the diagnostics view can show that it exists but
/// is claimed by something else.
pub fn enumerate() -> Result<Vec<HidCandidate>, TransportError> {
    let mut out = Vec::new();

    // SAFETY: the whole SetupAPI sequence is released before returning, and
    // every buffer handed to Windows is sized exactly as documented.
    unsafe {
        let hid_guid: GUID = HidD_GetHidGuid();

        let class_devs = SetupDiGetClassDevsW(
            Some(&hid_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .map_err(|error| TransportError::Os(format!("SetupDiGetClassDevsW: {error}")))?;

        let mut index = 0u32;
        loop {
            let mut interface = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(class_devs, None, &hid_guid, index, &mut interface)
                .is_err()
            {
                break;
            }
            index += 1;

            let mut required = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(
                class_devs,
                &interface,
                None,
                0,
                Some(&mut required),
                None,
            );
            if required == 0 {
                continue;
            }

            let mut buffer = vec![0u8; required as usize];
            let detail = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                class_devs,
                &interface,
                Some(detail),
                required,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }

            let path_wide: Vec<u16> = {
                let mut collected = Vec::with_capacity(260);
                let mut cursor = (*detail).DevicePath.as_ptr();
                loop {
                    let value = *cursor;
                    if value == 0 {
                        break;
                    }
                    collected.push(value);
                    cursor = cursor.add(1);
                }
                collected
            };
            let path = String::from_utf16_lossy(&path_wide);

            let Ok(handle) = open_path(&path) else {
                out.push(HidCandidate {
                    path,
                    vendor_id: 0,
                    product_id: 0,
                    version_number: 0,
                    usage_page: 0,
                    usage: 0,
                    product: None,
                    manufacturer: None,
                    serial: None,
                    input_report_len: 0,
                    output_report_len: 0,
                    feature_report_len: 0,
                });
                continue;
            };

            let mut attributes = HIDD_ATTRIBUTES {
                Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            let have_attributes = HidD_GetAttributes(handle, &mut attributes) != 0;
            let caps = query_caps(handle);

            let candidate = HidCandidate {
                vendor_id: if have_attributes {
                    attributes.VendorID
                } else {
                    0
                },
                product_id: if have_attributes {
                    attributes.ProductID
                } else {
                    0
                },
                version_number: if have_attributes {
                    attributes.VersionNumber
                } else {
                    0
                },
                usage_page: caps.as_ref().map(|c| c.usage_page).unwrap_or(0),
                usage: caps.as_ref().map(|c| c.usage).unwrap_or(0),
                product: read_string(handle, HidD_GetProductString),
                manufacturer: read_string(handle, HidD_GetManufacturerString),
                serial: read_string(handle, HidD_GetSerialNumberString),
                input_report_len: caps.as_ref().map(|c| c.input_len).unwrap_or(0),
                output_report_len: caps.as_ref().map(|c| c.output_len).unwrap_or(0),
                feature_report_len: caps.as_ref().map(|c| c.feature_len).unwrap_or(0),
                path,
            };
            let _ = CloseHandle(handle);
            out.push(candidate);
        }

        let _ = SetupDiDestroyDeviceInfoList(class_devs);
    }

    Ok(out)
}

/// An open HID report channel with overlapped I/O and real timeouts.
pub struct HidDevice {
    handle: HANDLE,
    input_len: u16,
    output_len: u16,
    pub reports_written: u64,
    pub reports_read: u64,
}

// SAFETY: the handle is owned exclusively and all access goes through &mut self.
unsafe impl Send for HidDevice {}

impl HidDevice {
    pub fn open(candidate: &HidCandidate) -> Result<Self, TransportError> {
        let handle = open_path(&candidate.path)?;

        // A deeper input queue keeps a burst of replies from being dropped when
        // the caller is a frame behind.
        // SAFETY: valid handle.
        unsafe {
            let _ = HidD_SetNumInputBuffers(handle, 64);
        }

        let (input_len, output_len) = match query_caps(handle) {
            Some(caps) => (caps.input_len, caps.output_len),
            None => (
                candidate.input_report_len.max(64),
                candidate.output_report_len.max(64),
            ),
        };

        Ok(Self {
            handle,
            input_len: input_len.max(1),
            output_len: output_len.max(1),
            reports_written: 0,
            reports_read: 0,
        })
    }

    /// Read a numbered feature without sending a device configuration command.
    pub fn read_feature(&mut self, buf: &mut [u8]) -> Result<(), TransportError> {
        if buf.is_empty() || buf.len() > u16::MAX as usize {
            return Err(TransportError::Os("invalid feature length".into()));
        }
        // SAFETY: the handle is owned and the mutable buffer covers the synchronous call.
        if unsafe { windows::Win32::Devices::HumanInterfaceDevice::HidD_GetFeature(
            self.handle, buf.as_mut_ptr().cast(), buf.len() as u32
        ) } == 0 {
            return Err(TransportError::Os(std::io::Error::last_os_error().to_string()));
        }
        self.reports_read += 1;
        Ok(())
    }

    pub fn input_report_len(&self) -> u16 {
        self.input_len
    }

    pub fn output_report_len(&self) -> u16 {
        self.output_len
    }

    /// Re-read VID/PID/version from the *open* handle via `HidD_GetAttributes`.
    ///
    /// This is the live identity check a write path runs before sending: the
    /// enumeration snapshot can be stale, but this answer comes from the handle
    /// the frame would actually ride on.
    pub fn attributes(&self) -> Result<(u16, u16, u16), TransportError> {
        let mut attributes = HIDD_ATTRIBUTES {
            Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        // SAFETY: the handle is owned by self and valid; the struct is sized
        // exactly as HidD_GetAttributes requires.
        let ok = unsafe { HidD_GetAttributes(self.handle, &mut attributes) };
        if ok == 0 {
            return Err(TransportError::Os(
                "HidD_GetAttributes failed on the open handle".into(),
            ));
        }
        Ok((
            attributes.VendorID,
            attributes.ProductID,
            attributes.VersionNumber,
        ))
    }

    /// Re-query the collection capabilities from the open handle.
    pub fn live_caps(&self) -> Option<Caps> {
        query_caps(self.handle)
    }

    /// Write one report. `report[0]` is the report id (0 for the ATK collection).
    ///
    /// The buffer must be exactly as long as the collection's output report
    /// length, which is why the caller pads to 32 bytes and we do not.
    pub fn write_report(&mut self, report: &[u8], timeout: Duration) -> Result<(), TransportError> {
        if std::env::var_os("ATK_DEBUG_WRITE").is_some() {
            eprintln!(
                "write_report len={} first=0x{:02X}",
                report.len(),
                report.first().copied().unwrap_or(0)
            );
        }
        // SAFETY: the event is created and closed within the call; the
        // OVERLAPPED struct lives on the stack for the whole operation.
        unsafe {
            let event = CreateEventW(None, true, false, PCWSTR::null())
                .map_err(|error| TransportError::Os(format!("CreateEventW: {error}")))?;
            let mut overlapped = OVERLAPPED {
                hEvent: event,
                ..Default::default()
            };

            // The bytes-written pointer must be NULL for an overlapped write:
            // the count belongs to GetOverlappedResult, not to the call that
            // started the I/O.
            let result = WriteFile(
                self.handle,
                Some(report),
                None,
                Some(&mut overlapped),
            );

            let outcome = match result {
                Ok(()) => Ok(()),
                Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => {
                    if WaitForSingleObject(event, timeout.as_millis() as u32) == WAIT_OBJECT_0 {
                        let mut transferred = 0u32;
                        GetOverlappedResult(self.handle, &overlapped, &mut transferred, false)
                            .map_err(|error| {
                                TransportError::Os(format!("GetOverlappedResult: {error}"))
                            })
                    } else {
                        // Cancel the pending write and wait for the cancellation
                        // before the stack OVERLAPPED/event are destroyed.
                        let _ = CancelIoEx(self.handle, Some(&overlapped));
                        let mut transferred = 0u32;
                        let _ =
                            GetOverlappedResult(self.handle, &overlapped, &mut transferred, true);
                        Err(TransportError::Timeout {
                            command: *report.first().unwrap_or(&0),
                            timeout_ms: timeout.as_millis() as u64,
                        })
                    }
                }
                Err(error) => Err(TransportError::Os(format!("WriteFile: {error}"))),
            };

            let _ = CloseHandle(event);
            if outcome.is_ok() {
                self.reports_written += 1;
            }
            outcome
        }
    }

    /// Write several reports, submitting every `WriteFile` before waiting for
    /// any completion.
    ///
    /// One `OVERLAPPED` (boxed, so its address is stable while pending) and one
    /// manual-reset event per report. A `WriteFile` that completes inline is
    /// recorded as done immediately; one that returns `ERROR_IO_PENDING` is
    /// kept in a list and waited for afterwards, in submission order, against a
    /// single deadline that starts after the last submission. A report that
    /// times out is cancelled with `CancelIoEx` and drained with
    /// `GetOverlappedResult(..., true)` before its event and `OVERLAPPED` are
    /// released.
    ///
    /// The reports are sent exactly as given and in order; this only changes
    /// *when* the caller waits, never what is on the wire. `timeout` bounds the
    /// waiting phase as a whole, not each report.
    pub fn write_reports_pipelined(
        &mut self,
        reports: &[Vec<u8>],
        timeout: Duration,
    ) -> BatchWriteOutcome {
        struct InFlight {
            index: usize,
            overlapped: Box<OVERLAPPED>,
            event: HANDLE,
        }

        let started = Instant::now();
        let mut outcomes: Vec<Option<Result<(), TransportError>>> =
            (0..reports.len()).map(|_| None).collect();
        let mut in_flight: Vec<InFlight> = Vec::new();

        // SAFETY: every OVERLAPPED lives in a Box for as long as its I/O can be
        // pending, the report slice outlives the function, and each event is
        // closed only after the I/O completed or was cancelled and drained.
        unsafe {
            for (index, report) in reports.iter().enumerate() {
                let event = match CreateEventW(None, true, false, PCWSTR::null()) {
                    Ok(event) => event,
                    Err(error) => {
                        outcomes[index] =
                            Some(Err(TransportError::Os(format!("CreateEventW: {error}"))));
                        continue;
                    }
                };
                let mut overlapped = Box::new(OVERLAPPED {
                    hEvent: event,
                    ..Default::default()
                });
                // Same rule as write_report: the bytes-written pointer stays
                // NULL for an overlapped write.
                let result = WriteFile(
                    self.handle,
                    Some(report.as_slice()),
                    None,
                    Some(&mut *overlapped),
                );
                match result {
                    Ok(()) => {
                        outcomes[index] = Some(Ok(()));
                        let _ = CloseHandle(event);
                    }
                    Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => {
                        in_flight.push(InFlight {
                            index,
                            overlapped,
                            event,
                        });
                    }
                    Err(error) => {
                        outcomes[index] =
                            Some(Err(TransportError::Os(format!("WriteFile: {error}"))));
                        let _ = CloseHandle(event);
                    }
                }
            }

            let submit_us = started.elapsed().as_micros() as u64;
            let deadline = Instant::now() + timeout;
            for flight in in_flight {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let wait_ms = remaining.as_millis().min(u32::MAX as u128) as u32;
                let waited = WaitForSingleObject(flight.event, wait_ms);
                let outcome = if waited == WAIT_OBJECT_0 {
                    let mut transferred = 0u32;
                    GetOverlappedResult(
                        self.handle,
                        &*flight.overlapped,
                        &mut transferred,
                        false,
                    )
                    .map(|_| ())
                    .map_err(|error| {
                        TransportError::Os(format!("GetOverlappedResult: {error}"))
                    })
                } else {
                    // Deadline hit (or the wait failed): cancel this IRP and
                    // wait for the cancellation to land before dropping the
                    // boxed OVERLAPPED and closing the event.
                    let _ = CancelIoEx(self.handle, Some(&*flight.overlapped));
                    let mut transferred = 0u32;
                    let _ = GetOverlappedResult(
                        self.handle,
                        &*flight.overlapped,
                        &mut transferred,
                        true,
                    );
                    Err(TransportError::Timeout {
                        command: reports[flight.index].first().copied().unwrap_or(0),
                        timeout_ms: timeout.as_millis() as u64,
                    })
                };
                outcomes[flight.index] = Some(outcome);
                let _ = CloseHandle(flight.event);
            }
            let total_us = started.elapsed().as_micros() as u64;
            let outcomes: Vec<Result<(), TransportError>> = outcomes
                .into_iter()
                .map(|outcome| {
                    outcome.unwrap_or(Err(TransportError::Os(
                        "report was submitted but has no recorded outcome".into(),
                    )))
                })
                .collect();
            let succeeded = outcomes.iter().filter(|outcome| outcome.is_ok()).count() as u64;
            self.reports_written += succeeded;
            return BatchWriteOutcome {
                outcomes,
                submit_us: Some(submit_us),
                total_us,
            };
        }
    }

    /// Read one input report, waiting at most `timeout`.
    pub fn read_report(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        let mut buffer = vec![0u8; self.input_len as usize];
        // SAFETY: the buffer is exactly input_len long and lives for the call.
        unsafe {
            let event = CreateEventW(None, true, false, PCWSTR::null())
                .map_err(|error| TransportError::Os(format!("CreateEventW: {error}")))?;
            let mut overlapped = OVERLAPPED {
                hEvent: event,
                ..Default::default()
            };

            let mut read = 0u32;
            let result = ReadFile(
                self.handle,
                Some(&mut buffer),
                Some(&mut read),
                Some(&mut overlapped),
            );

            let outcome = match result {
                Ok(()) => Ok(read),
                Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => {
                    if WaitForSingleObject(event, timeout.as_millis() as u32) == WAIT_OBJECT_0 {
                        let mut transferred = 0u32;
                        GetOverlappedResult(self.handle, &overlapped, &mut transferred, false)
                            .map(|_| transferred)
                            .map_err(|error| {
                                TransportError::Os(format!("GetOverlappedResult: {error}"))
                            })
                    } else {
                        // Cancel the pending read so its IRP does not linger on
                        // the handle, and wait for the cancellation to complete
                        // before the stack OVERLAPPED/event are destroyed.
                        let _ = CancelIoEx(self.handle, Some(&overlapped));
                        let mut transferred = 0u32;
                        let _ =
                            GetOverlappedResult(self.handle, &overlapped, &mut transferred, true);
                        Err(TransportError::Timeout {
                            command: 0,
                            timeout_ms: timeout.as_millis() as u64,
                        })
                    }
                }
                Err(error) => Err(TransportError::Os(format!("ReadFile: {error}"))),
            };

            let _ = CloseHandle(event);
            match outcome {
                Ok(read) => {
                    self.reports_read += 1;
                    buffer.truncate(read as usize);
                    Ok(buffer)
                }
                Err(error) => Err(error),
            }
        }
    }

    /// Discard anything already queued, so a reply from a previous exchange is
    /// never mistaken for the answer to the next one.
    pub fn drain(&mut self) {
        while self.read_report(Duration::from_millis(1)).is_ok() {}
    }

    /// Read the HID report descriptor.
    pub fn report_descriptor(&self) -> Result<Vec<u8>, TransportError> {
        descriptor_ioctl(self.handle, IOCTL_HID_GET_REPORT_DESCRIPTOR)
    }

    /// Read the physical descriptor. Surfaced by the CLI for completeness.
    pub fn physical_descriptor(&self) -> Result<Vec<u8>, TransportError> {
        descriptor_ioctl(self.handle, IOCTL_HID_GET_PHYSICAL_DESCRIPTOR)
    }
}

fn descriptor_ioctl(handle: HANDLE, ioctl: u32) -> Result<Vec<u8>, TransportError> {
    let mut buffer = vec![0u8; 4096];
    let mut returned = 0u32;
    // SAFETY: the buffer length is passed exactly, and the handle outlives the call.
    let result = unsafe {
        DeviceIoControl(
            handle,
            ioctl,
            None,
            0,
            Some(buffer.as_mut_ptr() as *mut c_void),
            buffer.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    match result {
        Ok(()) => {
            buffer.truncate(returned as usize);
            Ok(buffer)
        }
        Err(error) => Err(TransportError::Os(format!(
            "DeviceIoControl(0x{ioctl:08x}): {error}"
        ))),
    }
}

impl Drop for HidDevice {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this struct and is closed once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// A minimal HID report-descriptor reader: enough to list top-level collections
/// and their usage pages from a raw descriptor blob.
///
/// A diagnostic aid, not a full descriptor interpreter. It reads the short and
/// long item headers and reports collection start/end with usage page and usage,
/// which is what identifies a vendor collection.
pub fn parse_top_level_collections(descriptor: &[u8]) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    let mut usage_page: u16 = 0;
    let mut pending_usage: Option<u16> = None;
    let mut stack: Vec<(u16, u16)> = Vec::new();
    let mut index = 0usize;

    while index < descriptor.len() {
        let prefix = descriptor[index];
        index += 1;
        if prefix == 0xfe {
            // long item: prefix, bDataSize, bLongItemTag, data...
            if index + 1 >= descriptor.len() {
                break;
            }
            let size = descriptor[index] as usize;
            index += 2 + size;
            continue;
        }
        let size_code = prefix & 0x03;
        let item_type = (prefix >> 2) & 0x03;
        let tag = prefix >> 4;
        let size = match size_code {
            3 => 4,
            other => other as usize,
        };
        let data_start = index;
        if data_start + size > descriptor.len() {
            break;
        }
        let value = match size {
            0 => 0u32,
            1 => descriptor[data_start] as u32,
            2 => u16::from_le_bytes([descriptor[data_start], descriptor[data_start + 1]]) as u32,
            4 => u32::from_le_bytes([
                descriptor[data_start],
                descriptor[data_start + 1],
                descriptor[data_start + 2],
                descriptor[data_start + 3],
            ]),
            _ => 0,
        };
        index = data_start + size;

        match (item_type, tag) {
            // global, Usage Page
            (1, 0) => usage_page = value as u16,
            // local, Usage
            (2, 0) => pending_usage = Some(value as u16),
            // main, Collection
            (0, 10) => {
                stack.push((usage_page, pending_usage.unwrap_or(0)));
                pending_usage = None;
            }
            // main, End Collection
            (0, 12) => {
                if let Some(collection) = stack.pop() {
                    if stack.is_empty() {
                        out.push(collection);
                    }
                }
            }
            _ => {}
        }
    }

    out
}

/// Wall-clock measure for the CLI's descriptor read.
pub struct Stopwatch(Instant);

impl Stopwatch {
    pub fn start() -> Self {
        Self(Instant::now())
    }

    pub fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_descriptor_parser_finds_a_vendor_collection() {
        let descriptor = [
            0x06, 0x60, 0xff, // Usage Page (Vendor 0xFF60)
            0x09, 0x61, // Usage (0x61)
            0xa1, 0x01, // Collection (Application)
            0x75, 0x08, // Report Size (8)
            0x95, 0x20, // Report Count (32)
            0x81, 0x02, // Input (Data,Var,Abs)
            0xc0, // End Collection
        ];
        assert_eq!(
            parse_top_level_collections(&descriptor),
            vec![(0xff60, 0x61)]
        );
    }

    #[test]
    fn parser_ignores_nested_collections() {
        let descriptor = [
            0x06, 0x01, 0x00, // Usage Page (Generic Desktop)
            0x09, 0x06, // Usage (Keyboard)
            0xa1, 0x01, // Collection (Application)
            0x05, 0x07, // Usage Page (Keyboard)
            0x19, 0xe0, // Usage Minimum
            0x29, 0xe7, // Usage Maximum
            0x75, 0x01, // Report Size
            0x95, 0x08, // Report Count
            0x81, 0x02, // Input
            0xc0, // End Collection
        ];
        assert_eq!(
            parse_top_level_collections(&descriptor),
            vec![(0x0001, 0x0006)]
        );
    }

    #[test]
    fn a_truncated_descriptor_does_not_panic() {
        for length in 0..8 {
            let descriptor = &[0x06, 0x60, 0xff, 0x09, 0x61, 0xa1, 0x01, 0xc0][..length];
            let _ = parse_top_level_collections(descriptor);
        }
    }
}
