//! The Windows side of the driver link: SetupAPI to find the device, `DeviceIoControl` to talk to it.
//!
//! Everything above this file works on byte slices. This is the only place that
//! knows a real handle exists, and the only place in `bridge-core` that needs
//! `unsafe`.
//!
//! Two rules this module exists to enforce:
//!
//! * A missing driver returns [`DriverError::NotInstalled`]. It never falls back
//!   to the mock. A mock that answers like a driver is how "the bridge works"
//!   gets claimed while no driver exists.
//! * Overlapped I/O never leaks or frees a pending buffer/OVERLAPPED: if an
//!   operation is cancelled via `CancelIoEx`, the caller strictly waits for
//!   `GetOverlappedResult(..., true)` before releasing `OVERLAPPED` or its
//!   associated output buffer.

use crate::driver_ipc::{DriverError, DriverFrame};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// What a failed Win32 driver call means for the *connection*.
///
/// Treating any error as fatal would end the bridge session the first time the
/// driver ring is empty (`ERROR_NOT_FOUND` / `ERROR_NO_MORE_ITEMS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorSeverity {
    /// The call returned no data; the connection is healthy.
    Benign,
    /// Something failed, but the handle is still usable.
    Recoverable,
    /// The device is gone or the handle is invalid; reconnect is required.
    Fatal,
}

/// Classify a Win32 error code from `CreateFileW` / `DeviceIoControl` /
/// `GetOverlappedResult` into connection severity.
pub fn classify_win32_error(code: u32) -> ErrorSeverity {
    match code {
        // 259 ERROR_NO_MORE_ITEMS / 1168 ERROR_NOT_FOUND: nothing new.
        259 | 1168 => ErrorSeverity::Benign,
        // 1 ERROR_INVALID_FUNCTION, 5 ERROR_ACCESS_DENIED,
        // 87 ERROR_INVALID_PARAMETER, 995 ERROR_OPERATION_ABORTED.
        // The driver is alive; the request was invalid or cancelled.
        1 | 5 | 87 | 995 => ErrorSeverity::Recoverable,
        // 2 ERROR_FILE_NOT_FOUND, 6 ERROR_INVALID_HANDLE, 21 ERROR_NOT_READY,
        // 31 ERROR_GEN_FAILURE, 1167 ERROR_DEVICE_NOT_CONNECTED.
        2 | 6 | 21 | 31 | 1167 => ErrorSeverity::Fatal,
        // Anything unmapped is treated as recoverable: killing the session
        // on an unexpected code is worse than retrying a call that may work.
        _ => ErrorSeverity::Recoverable,
    }
}

/// Connection lifecycle state for [`OverlappedDriverWorker`] and the HID
/// bridge session. Reused so the UI sees one vocabulary for "connected",
/// "waiting to retry, attempt N" and "stopped".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConnectionState {
    Disconnected,
    Connected,
    Reconnecting { attempt: u32 },
    Stopped,
}

impl Default for ConnectionState {
    fn default() -> Self {
        Self::Disconnected
    }
}

/// Exponential backoff schedule for driver reconnects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectBackoff {
    initial: Duration,
    max: Duration,
    attempt: u32,
}

impl ReconnectBackoff {
    pub fn new(initial: Duration, max: Duration) -> Self {
        let initial = initial.max(Duration::from_millis(1));
        let max = max.max(initial);
        Self {
            initial,
            max,
            attempt: 0,
        }
    }

    /// Return the delay for the current attempt and advance the attempt counter.
    pub fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(16);
        let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
        let delay = self.initial.saturating_mul(factor).min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

/// State machine governing disconnect detection and reconnect backoff.
#[derive(Debug, Clone)]
pub struct ReconnectStateMachine {
    state: ConnectionState,
    backoff: ReconnectBackoff,
}

impl ReconnectStateMachine {
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self {
            state: ConnectionState::Disconnected,
            backoff: ReconnectBackoff::new(initial, max),
        }
    }

    pub fn state(&self) -> ConnectionState {
        self.state
    }

    pub fn attempt(&self) -> u32 {
        self.backoff.attempt()
    }

    pub fn on_connected(&mut self) {
        self.backoff.reset();
        self.state = ConnectionState::Connected;
    }

    /// Reflect that the link was closed explicitly, without spending a retry.
    pub fn on_disconnected(&mut self) {
        self.state = ConnectionState::Disconnected;
    }

    /// Handle an I/O error classified by [`classify_win32_error`].
    ///
    /// Returns `Some(delay)` when the error is fatal and the worker should
    /// drop the handle and wait before reconnecting.
    pub fn on_error(&mut self, severity: ErrorSeverity) -> Option<Duration> {
        match severity {
            ErrorSeverity::Benign | ErrorSeverity::Recoverable => None,
            ErrorSeverity::Fatal => {
                let attempt = self.backoff.attempt();
                let delay = self.backoff.next_delay();
                self.state = ConnectionState::Reconnecting { attempt };
                Some(delay)
            }
        }
    }

    /// Record a failed connection attempt and return the backoff delay.
    pub fn on_connect_failed(&mut self) -> Duration {
        let attempt = self.backoff.attempt();
        let delay = self.backoff.next_delay();
        self.state = ConnectionState::Reconnecting { attempt };
        delay
    }

    pub fn on_stop(&mut self) {
        self.state = ConnectionState::Stopped;
    }
}

/// Snapshot of [`OverlappedDriverWorker`] state for diagnostics and UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerStatus {
    pub connected: bool,
    pub state: ConnectionState,
    pub frames_received: u64,
    pub reconnects: u64,
    pub generation: u64,
    pub last_error: Option<String>,
}

impl Default for WorkerStatus {
    fn default() -> Self {
        Self {
            connected: false,
            state: ConnectionState::Disconnected,
            frames_received: 0,
            reconnects: 0,
            generation: 0,
            last_error: None,
        }
    }
}

#[derive(Debug, Default)]
struct LatestFrameInner {
    latest: Option<DriverFrame>,
    generation: u64,
    connected: bool,
    state: Option<ConnectionState>,
    frames_received: u64,
    reconnects: u64,
    last_error: Option<String>,
}

/// Non-blocking single-slot buffer holding the latest valid [`DriverFrame`].
///
/// The I/O worker publishes newly decoded valid frames here; the lighting
/// engine reads the latest frame without ever blocking on kernel I/O.
#[derive(Debug, Default)]
pub struct LatestFrameSlot {
    inner: Mutex<LatestFrameInner>,
}

impl LatestFrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publish a frame if `frame.frame_valid` is true.
    ///
    /// Invalid/uncommitted frames (`!frame.frame_valid`) do not overwrite a
    /// previously valid frame and return `false`.
    pub fn publish(&self, frame: DriverFrame) -> bool {
        if !frame.frame_valid {
            return false;
        }
        let mut inner = self.inner.lock();
        inner.latest = Some(frame);
        inner.generation = inner.generation.wrapping_add(1);
        inner.frames_received = inner.frames_received.wrapping_add(1);
        true
    }

    /// Clone the latest valid frame without consuming it.
    pub fn latest(&self) -> Option<DriverFrame> {
        self.inner.lock().latest.clone()
    }

    /// Clone the latest valid frame only if `generation` has advanced past
    /// `last_generation`, updating `last_generation` on a hit.
    pub fn latest_if_newer(&self, last_generation: &mut u64) -> Option<DriverFrame> {
        let inner = self.inner.lock();
        if inner.generation != *last_generation {
            if let Some(frame) = &inner.latest {
                *last_generation = inner.generation;
                return Some(frame.clone());
            }
        }
        None
    }

    /// Take and clear the latest valid frame.
    pub fn take_latest(&self) -> Option<DriverFrame> {
        self.inner.lock().latest.take()
    }

    pub fn set_state(&self, state: ConnectionState, connected: bool, last_error: Option<String>) {
        let mut inner = self.inner.lock();
        inner.state = Some(state);
        inner.connected = connected;
        inner.last_error = last_error;
    }

    pub fn record_reconnect(&self) {
        let mut inner = self.inner.lock();
        inner.reconnects = inner.reconnects.wrapping_add(1);
    }

    pub fn status(&self) -> WorkerStatus {
        let inner = self.inner.lock();
        WorkerStatus {
            connected: inner.connected,
            state: inner.state.unwrap_or(ConnectionState::Disconnected),
            frames_received: inner.frames_received,
            reconnects: inner.reconnects,
            generation: inner.generation,
            last_error: inner.last_error.clone(),
        }
    }
}

/// Convert a [`DriverError`] from OS/IOCTL into [`ErrorSeverity`] when possible.
pub fn classify_driver_error(error: &DriverError) -> ErrorSeverity {
    match error {
        DriverError::NotFound => ErrorSeverity::Benign,
        DriverError::NotInstalled => ErrorSeverity::Fatal,
        DriverError::RevisionMismatch { .. }
        | DriverError::WrongSize { .. }
        | DriverError::BadLampCount { .. }
        | DriverError::BadTopology { .. }
        | DriverError::BadAutonomousMode { .. }
        | DriverError::ColourCountMismatch { .. }
        | DriverError::UnsupportedLayout { .. }
        | DriverError::DescriptorTooLong { .. }
        | DriverError::Truncated { .. }
        | DriverError::NotSupported { .. } => ErrorSeverity::Recoverable,
        DriverError::Os(_) => ErrorSeverity::Recoverable,
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        classify_win32_error, ErrorSeverity, LatestFrameSlot,
        ReconnectStateMachine, WorkerStatus,
    };
    use crate::driver_ipc::{
        self, ioctl, DeviceInfo, DriverClient, DriverError, DriverFrame, DriverState,
        ReportDescriptor,
    };
    use lamparray::TopologyKind;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use std::time::Duration;
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, HANDLE,
        WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };
    use windows::Win32::System::IO::{
        CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
    };

    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(2);
    const DEFAULT_IO_TIMEOUT: Duration = Duration::from_millis(250);
    const DEFAULT_BACKOFF_INITIAL: Duration = Duration::from_millis(100);
    const DEFAULT_BACKOFF_MAX: Duration = Duration::from_secs(5);

    fn win32_code(error: &windows::core::Error) -> Option<u32> {
        let hr = error.code().0 as u32;
        if (hr & 0xFFFF_0000) == 0x8007_0000 {
            Some(hr & 0xFFFF)
        } else {
            None
        }
    }

    fn duration_to_wait_ms(timeout: Option<Duration>) -> u32 {
        match timeout {
            Some(d) => u32::try_from(d.as_millis()).unwrap_or(u32::MAX - 1),
            None => INFINITE,
        }
    }

    /// The device interface GUID the driver publishes, in the layout a Win32
    /// `GUID` has in memory.
    pub(crate) fn interface_guid() -> GUID {
        let b = ioctl::DEVICE_INTERFACE_GUID;
        GUID {
            data1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            data2: u16::from_le_bytes([b[4], b[5]]),
            data3: u16::from_le_bytes([b[6], b[7]]),
            data4: [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
        }
    }

    /// Every device path Windows currently has for our interface class.
    fn device_paths() -> Result<Vec<String>, DriverError> {
        let guid = interface_guid();
        let mut out = Vec::new();

        // SAFETY: the SetupAPI sequence is released before returning, and each
        // buffer handed to Windows is sized from the value Windows asked for.
        unsafe {
            let class_devs = match SetupDiGetClassDevsW(
                Some(&guid),
                PCWSTR::null(),
                None,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            ) {
                Ok(devs) => devs,
                Err(error) => {
                    return Err(DriverError::Os(format!("SetupDiGetClassDevsW: {error}")))
                }
            };

            let mut index = 0u32;
            loop {
                let mut interface = SP_DEVICE_INTERFACE_DATA {
                    cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInterfaces(class_devs, None, &guid, index, &mut interface)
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

                let mut wide = Vec::with_capacity(260);
                let mut cursor = (*detail).DevicePath.as_ptr();
                loop {
                    let value = *cursor;
                    if value == 0 {
                        break;
                    }
                    wide.push(value);
                    cursor = cursor.add(1);
                }
                out.push(String::from_utf16_lossy(&wide));
            }

            let _ = SetupDiDestroyDeviceInfoList(class_devs);
        }

        Ok(out)
    }

    /// Open a device interface path.
    ///
    /// The driver SDDL (`D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;BU)`) grants
    /// ordinary users read-only access (`FILE_GENERIC_READ`).
    fn open_path(path: &str, overlapped: bool) -> Result<HANDLE, DriverError> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let flags = if overlapped {
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_OVERLAPPED)
        } else {
            FILE_ATTRIBUTE_NORMAL
        };

        // SAFETY: `wide` is NUL-terminated and outlives the call.
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
            .map_err(|error| {
                if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() {
                    DriverError::NotInstalled
                } else {
                    DriverError::Os(format!("CreateFileW {path}: {error}"))
                }
            })
        }
    }

    /// A live connection to the virtual driver.
    pub struct WindowsDriverClient {
        handle: HANDLE,
        io_event: Option<HANDLE>,
        overlapped: bool,
        /// Cleared once a call fails with a fatal device/handle error.
        alive: bool,
    }

    // SAFETY: `handle` and `io_event` are owned exclusively by this value and
    // only touched through `&mut self`, so moving it across threads cannot race.
    unsafe impl Send for WindowsDriverClient {}

    impl WindowsDriverClient {
        /// Connect to the first device of our interface class using
        /// `FILE_FLAG_OVERLAPPED`.
        pub fn connect() -> Result<Self, DriverError> {
            let paths = device_paths()?;
            let path = paths.first().ok_or(DriverError::NotInstalled)?;
            Self::open_overlapped(path)
        }

        /// Connect to the first device of our interface class using
        /// synchronous I/O (for initial bring-up and diagnostics).
        pub fn connect_sync() -> Result<Self, DriverError> {
            let paths = device_paths()?;
            let path = paths.first().ok_or(DriverError::NotInstalled)?;
            Self::open_sync(path)
        }

        /// Open a specific device interface path with `FILE_FLAG_OVERLAPPED`.
        pub fn open_overlapped(path: &str) -> Result<Self, DriverError> {
            let handle = open_path(path, true)?;
            // SAFETY: manual-reset event, initially non-signaled, owned by this client.
            let io_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
                Ok(event) => event,
                Err(error) => {
                    // SAFETY: `handle` was just opened and is not owned elsewhere.
                    unsafe {
                        let _ = CloseHandle(handle);
                    }
                    return Err(DriverError::Os(format!("CreateEventW: {error}")));
                }
            };

            let mut client = Self {
                handle,
                io_event: Some(io_event),
                overlapped: true,
                alive: true,
            };
            client.verify_abi()?;
            Ok(client)
        }

        /// Open a specific device interface path synchronously (diagnostics).
        pub fn open_sync(path: &str) -> Result<Self, DriverError> {
            let handle = open_path(path, false)?;
            let mut client = Self {
                handle,
                io_event: None,
                overlapped: false,
                alive: true,
            };
            client.verify_abi()?;
            Ok(client)
        }

        fn verify_abi(&mut self) -> Result<(), DriverError> {
            // Prove the thing we opened really speaks this protocol before
            // anyone uses it: an unrelated device sharing the interface class
            // would otherwise fail later, in the middle of a lighting frame.
            let info = self.info()?;
            if info.abi_version != driver_ipc::ABI_VERSION {
                return Err(DriverError::RevisionMismatch {
                    found: info.abi_version,
                    expected: driver_ipc::ABI_VERSION,
                });
            }
            Ok(())
        }

        pub fn is_overlapped(&self) -> bool {
            self.overlapped
        }

        pub fn is_alive(&self) -> bool {
            self.alive
        }

        /// Whether any device of our interface class is present, without opening it.
        pub fn is_present() -> Result<bool, DriverError> {
            Ok(!device_paths()?.is_empty())
        }

        /// The device paths Windows currently reports, for diagnostics.
        pub fn device_paths_for_diagnostics() -> Result<Vec<String>, DriverError> {
            device_paths()
        }

        fn handle_win32_error(&mut self, code: u32, context: &str, err_msg: &str) -> DriverError {
            match classify_win32_error(code) {
                ErrorSeverity::Benign => DriverError::NotFound,
                ErrorSeverity::Recoverable => DriverError::Os(format!("{context}: {err_msg}")),
                ErrorSeverity::Fatal => {
                    self.alive = false;
                    DriverError::Os(format!("{context}: {err_msg}"))
                }
            }
        }

        /// Synchronous `DeviceIoControl` path for diagnostic handles.
        pub fn ioctl_sync(
            &mut self,
            code: u32,
            input: Option<&[u8]>,
            output: &mut [u8],
        ) -> Result<usize, DriverError> {
            if !self.alive {
                return Err(DriverError::NotInstalled);
            }
            let mut returned = 0u32;
            let input_ptr = input.map(|bytes| bytes.as_ptr() as *const core::ffi::c_void);
            let input_len = input.map(|bytes| bytes.len() as u32).unwrap_or(0);

            // SAFETY: both buffers come from live slices whose lengths are passed
            // alongside them; `returned` is a local.
            let result = unsafe {
                DeviceIoControl(
                    self.handle,
                    code,
                    input_ptr,
                    input_len,
                    Some(output.as_mut_ptr() as *mut core::ffi::c_void),
                    output.len() as u32,
                    Some(&mut returned),
                    None,
                )
            };

            match result {
                Ok(()) => Ok(returned as usize),
                Err(error) => {
                    let w32 = win32_code(&error).unwrap_or(0);
                    Err(self.handle_win32_error(
                        w32,
                        &format!("DeviceIoControl 0x{code:08X}"),
                        &error.to_string(),
                    ))
                }
            }
        }

        /// Overlapped `DeviceIoControl` with optional `stop_event` and `timeout`.
        ///
        /// If the operation is pending and either `stop_event` is signaled or
        /// `timeout` expires, this calls `CancelIoEx` and **strictly waits for
        /// `GetOverlappedResult(..., true)`** before returning, ensuring `OVERLAPPED`
        /// and `output` are never freed while the kernel still references them.
        pub fn ioctl_overlapped(
            &mut self,
            code: u32,
            input: Option<&[u8]>,
            output: &mut [u8],
            stop_event: Option<HANDLE>,
            timeout: Option<Duration>,
        ) -> Result<usize, DriverError> {
            if !self.alive {
                return Err(DriverError::NotInstalled);
            }
            let io_event = self.io_event.ok_or_else(|| {
                DriverError::Os("ioctl_overlapped called on synchronous handle".into())
            })?;

            // SAFETY: `io_event` is a valid manual-reset event owned by `self`.
            if let Err(error) = unsafe { ResetEvent(io_event) } {
                return Err(DriverError::Os(format!("ResetEvent: {error}")));
            }

            // Box `OVERLAPPED` so its address stays pinned for the lifetime of
            // the kernel IRP.
            let mut overlapped = Box::new(OVERLAPPED {
                hEvent: io_event,
                ..Default::default()
            });

            let mut returned = 0u32;
            let input_ptr = input.map(|bytes| bytes.as_ptr() as *const core::ffi::c_void);
            let input_len = input.map(|bytes| bytes.len() as u32).unwrap_or(0);

            // SAFETY: `input` and `output` remain live until this function
            // returns, and if the IRP goes pending we strictly wait for
            // `GetOverlappedResult(..., true)` before dropping `overlapped` or
            // releasing `output`.
            let result = unsafe {
                DeviceIoControl(
                    self.handle,
                    code,
                    input_ptr,
                    input_len,
                    Some(output.as_mut_ptr() as *mut core::ffi::c_void),
                    output.len() as u32,
                    Some(&mut returned),
                    Some(&mut *overlapped),
                )
            };

            match result {
                Ok(()) => Ok(returned as usize),
                Err(error) if error.code() == ERROR_IO_PENDING.to_hresult() => {
                    let wait_ms = duration_to_wait_ms(timeout);
                    let io_signaled = match stop_event {
                        Some(stop) => {
                            let handles = [stop, io_event];
                            // SAFETY: both `stop` and `io_event` are valid event handles.
                            let wait_res =
                                unsafe { WaitForMultipleObjects(&handles, false, wait_ms) };
                            wait_res == WAIT_EVENT(WAIT_OBJECT_0.0 + 1)
                        }
                        None => {
                            // SAFETY: `io_event` is a valid event handle.
                            let wait_res = unsafe { WaitForSingleObject(io_event, wait_ms) };
                            wait_res == WAIT_OBJECT_0
                        }
                    };

                    if io_signaled {
                        let mut transferred = 0u32;
                        // SAFETY: `overlapped` and `output` are still pinned/live.
                        let res = unsafe {
                            GetOverlappedResult(self.handle, &*overlapped, &mut transferred, true)
                        };
                        match res {
                            Ok(()) => Ok(transferred as usize),
                            Err(err) => {
                                let w32 = win32_code(&err).unwrap_or(0);
                                Err(self.handle_win32_error(
                                    w32,
                                    &format!("GetOverlappedResult 0x{code:08X}"),
                                    &err.to_string(),
                                ))
                            }
                        }
                    } else {
                        // Cancel the pending IRP and STRICTLY wait for final
                        // completion before dropping `overlapped` or `output`.
                        // SAFETY: `self.handle` and `overlapped` are valid; we
                        // block in `GetOverlappedResult(..., true)` until the
                        // kernel releases both `overlapped` and `output`.
                        unsafe {
                            let _ = CancelIoEx(self.handle, Some(&*overlapped));
                            let mut transferred = 0u32;
                            let final_res = GetOverlappedResult(
                                self.handle,
                                &*overlapped,
                                &mut transferred,
                                true,
                            );
                            match final_res {
                                Ok(()) => {
                                    // Completed just before cancellation took effect.
                                    if stop_event
                                        .map(|s| WaitForSingleObject(s, 0) == WAIT_OBJECT_0)
                                        .unwrap_or(false)
                                    {
                                        Err(DriverError::Os(format!(
                                            "DeviceIoControl 0x{code:08X}: cancelled"
                                        )))
                                    } else {
                                        Ok(transferred as usize)
                                    }
                                }
                                Err(err) => {
                                    let w32 = win32_code(&err).unwrap_or(ERROR_OPERATION_ABORTED.0);
                                    Err(self.handle_win32_error(
                                        w32,
                                        &format!("DeviceIoControl 0x{code:08X} (cancelled)"),
                                        &err.to_string(),
                                    ))
                                }
                            }
                        }
                    }
                }
                Err(error) => {
                    let w32 = win32_code(&error).unwrap_or(0);
                    Err(self.handle_win32_error(
                        w32,
                        &format!("DeviceIoControl 0x{code:08X}"),
                        &error.to_string(),
                    ))
                }
            }
        }

        /// Query the same driver handle used for the frame being verified.
        pub fn vhf_diagnostics(&mut self) -> Result<driver_ipc::VhfDiagnostics, DriverError> {
            let mut bytes = [0; driver_ipc::VHF_DIAGNOSTICS_BYTES];
            let got = self.ioctl(ioctl::GET_DIAGNOSTICS, None, &mut bytes)?;
            driver_ipc::decode_vhf_diagnostics(&bytes[..got])
        }

        /// Fetch the latest frame with optional cancellation and timeout.
        pub fn next_frame_cancellable(
            &mut self,
            stop_event: Option<HANDLE>,
            timeout: Option<Duration>,
        ) -> Result<DriverFrame, DriverError> {
            let mut buffer = vec![0u8; driver_ipc::FRAME_ALLOCATED_BYTES];
            let got = if self.overlapped {
                self.ioctl_overlapped(ioctl::GET_FRAME, None, &mut buffer, stop_event, timeout)?
            } else {
                self.ioctl_sync(ioctl::GET_FRAME, None, &mut buffer)?
            };
            if got == 0 {
                return Err(DriverError::NotFound);
            }
            driver_ipc::decode_frame(&buffer[..got])
        }

        fn ioctl(
            &mut self,
            code: u32,
            input: Option<&[u8]>,
            output: &mut [u8],
        ) -> Result<usize, DriverError> {
            if self.overlapped {
                self.ioctl_overlapped(code, input, output, None, None)
            } else {
                self.ioctl_sync(code, input, output)
            }
        }
    }

    impl Drop for WindowsDriverClient {
        fn drop(&mut self) {
            // SAFETY: both handles are owned by this value and closed once.
            unsafe {
                if let Some(event) = self.io_event.take() {
                    let _ = CloseHandle(event);
                }
                let _ = CloseHandle(self.handle);
            }
        }
    }

    impl DriverClient for WindowsDriverClient {
        fn info(&mut self) -> Result<DeviceInfo, DriverError> {
            let mut buffer = vec![0u8; driver_ipc::DEVICE_INFO_WIRE_BYTES];
            let got = self.ioctl(ioctl::GET_INFO, None, &mut buffer)?;
            if got == 0 {
                return Err(DriverError::Truncated {
                    what: "device info",
                    needed: driver_ipc::DEVICE_INFO_WIRE_BYTES,
                    got,
                });
            }
            driver_ipc::decode_device_info(&buffer[..got])
        }

        fn next_frame(&mut self) -> Result<DriverFrame, DriverError> {
            self.next_frame_cancellable(None, None)
        }

        fn state(&mut self) -> Result<DriverState, DriverError> {
            let mut buffer = vec![0u8; driver_ipc::STATE_WIRE_BYTES];
            let got = self.ioctl(ioctl::GET_STATE, None, &mut buffer)?;
            if got == 0 {
                return Err(DriverError::Truncated {
                    what: "driver state",
                    needed: driver_ipc::STATE_WIRE_BYTES,
                    got,
                });
            }
            driver_ipc::decode_state(&buffer[..got])
        }

        fn set_autonomous(&mut self, _enabled: bool) -> Result<(), DriverError> {
            Err(DriverError::NotSupported {
                what: "IOCTL_ATK_VLAMP_SET_AUTONOMOUS",
            })
        }

        fn set_topology(&mut self, _topology: TopologyKind) -> Result<(), DriverError> {
            Err(DriverError::NotSupported {
                what: "IOCTL_ATK_VLAMP_SET_TOPOLOGY",
            })
        }

        fn descriptor(&mut self) -> Result<ReportDescriptor, DriverError> {
            let mut buffer = vec![0u8; driver_ipc::DESCRIPTOR_MAX_BYTES];
            let got = self.ioctl(ioctl::GET_DESCRIPTOR, None, &mut buffer)?;
            if got == 0 {
                return Err(DriverError::Truncated {
                    what: "report descriptor",
                    needed: 1,
                    got: 0,
                });
            }
            driver_ipc::decode_descriptor(&buffer[..got])
        }
    }

    struct StopEvent(HANDLE);

    // SAFETY: Win32 event handles can be signaled from any thread via `SetEvent`
    // and waited on from the worker thread; closed only when the last `Arc` drops
    // (after `JoinHandle::join`).
    unsafe impl Send for StopEvent {}
    unsafe impl Sync for StopEvent {}

    impl StopEvent {
        fn new() -> Result<Self, DriverError> {
            // SAFETY: manual-reset, initially non-signaled anonymous event.
            let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
                .map_err(|error| DriverError::Os(format!("CreateEventW (stop): {error}")))?;
            Ok(Self(handle))
        }

        fn handle(&self) -> HANDLE {
            self.0
        }

        fn signal(&self) {
            // SAFETY: `self.0` is a valid event handle until `Drop`.
            unsafe {
                let _ = SetEvent(self.0);
            }
        }

        /// Sleep up to `duration` unless `stop` is signaled first.
        /// Returns `true` if `stop` was signaled.
        fn wait_interruptible(&self, duration: Duration) -> bool {
            let ms = duration_to_wait_ms(Some(duration));
            if ms == 0 {
                // SAFETY: `self.0` is valid.
                return unsafe { WaitForSingleObject(self.0, 0) } == WAIT_OBJECT_0;
            }
            // SAFETY: `self.0` is valid.
            let res = unsafe { WaitForSingleObject(self.0, ms) };
            res != WAIT_TIMEOUT
        }
    }

    impl Drop for StopEvent {
        fn drop(&mut self) {
            // SAFETY: `self.0` is owned by `StopEvent` and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Background overlapped I/O worker that maintains a [`LatestFrameSlot`],
    /// detects disconnects, reconnects with exponential backoff, and shuts down
    /// cleanly via `stop_event` + `CancelIoEx` + thread join.
    pub struct OverlappedDriverWorker {
        slot: Arc<LatestFrameSlot>,
        stop_flag: Arc<AtomicBool>,
        stop_event: Arc<StopEvent>,
        thread: Option<JoinHandle<()>>,
    }

    impl OverlappedDriverWorker {
        pub fn start_default() -> Result<Self, DriverError> {
            Self::start(
                DEFAULT_POLL_INTERVAL,
                DEFAULT_BACKOFF_INITIAL,
                DEFAULT_BACKOFF_MAX,
            )
        }

        pub fn start(
            poll_interval: Duration,
            backoff_initial: Duration,
            backoff_max: Duration,
        ) -> Result<Self, DriverError> {
            let slot = Arc::new(LatestFrameSlot::new());
            let stop_flag = Arc::new(AtomicBool::new(false));
            let stop_event = Arc::new(StopEvent::new()?);

            let worker_slot = Arc::clone(&slot);
            let worker_stop_flag = Arc::clone(&stop_flag);
            let worker_stop_event = Arc::clone(&stop_event);

            let thread = std::thread::Builder::new()
                .name("atk-driver-io".into())
                .spawn(move || {
                    worker_loop(
                        worker_slot,
                        worker_stop_flag,
                        worker_stop_event,
                        poll_interval,
                        backoff_initial,
                        backoff_max,
                    );
                })
                .map_err(|error| DriverError::Os(format!("spawn driver worker: {error}")))?;

            Ok(Self {
                slot,
                stop_flag,
                stop_event,
                thread: Some(thread),
            })
        }

        pub fn slot(&self) -> &Arc<LatestFrameSlot> {
            &self.slot
        }

        pub fn latest_frame(&self) -> Option<DriverFrame> {
            self.slot.latest()
        }

        pub fn status(&self) -> WorkerStatus {
            self.slot.status()
        }

        pub fn stop(&mut self) {
            self.stop_flag.store(true, Ordering::Release);
            self.stop_event.signal();
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for OverlappedDriverWorker {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn worker_loop(
        slot: Arc<LatestFrameSlot>,
        stop_flag: Arc<AtomicBool>,
        stop_event: Arc<StopEvent>,
        poll_interval: Duration,
        backoff_initial: Duration,
        backoff_max: Duration,
    ) {
        let mut machine = ReconnectStateMachine::new(backoff_initial, backoff_max);
        let mut client: Option<WindowsDriverClient> = None;

        while !stop_flag.load(Ordering::Acquire) {
            if client.is_none() {
                match WindowsDriverClient::connect() {
                    Ok(c) => {
                        machine.on_connected();
                        slot.set_state(machine.state(), true, None);
                        client = Some(c);
                    }
                    Err(err) => {
                        let delay = machine.on_connect_failed();
                        slot.set_state(machine.state(), false, Some(err.to_string()));
                        if stop_event.wait_interruptible(delay) {
                            break;
                        }
                        continue;
                    }
                }
            }

            let active = client.as_mut().expect("checked Some above");
            match active.next_frame_cancellable(Some(stop_event.handle()), Some(DEFAULT_IO_TIMEOUT))
            {
                Ok(frame) => {
                    let _ = slot.publish(frame);
                    if !poll_interval.is_zero() && stop_event.wait_interruptible(poll_interval) {
                        break;
                    }
                }
                Err(DriverError::NotFound) => {
                    if !poll_interval.is_zero() && stop_event.wait_interruptible(poll_interval) {
                        break;
                    }
                }
                Err(err) => {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let severity = if !active.is_alive() {
                        ErrorSeverity::Fatal
                    } else {
                        ErrorSeverity::Recoverable
                    };
                    if let Some(delay) = machine.on_error(severity) {
                        client = None;
                        slot.record_reconnect();
                        slot.set_state(machine.state(), false, Some(err.to_string()));
                        if stop_event.wait_interruptible(delay) {
                            break;
                        }
                    } else if !poll_interval.is_zero()
                        && stop_event.wait_interruptible(poll_interval)
                    {
                        break;
                    }
                }
            }
        }

        drop(client);
        machine.on_stop();
        slot.set_state(machine.state(), false, None);
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{ConnectionState, LatestFrameSlot, WorkerStatus};
    use crate::driver_ipc::{
        DeviceInfo, DriverClient, DriverError, DriverFrame, DriverState, ReportDescriptor,
    };
    use lamparray::TopologyKind;
    use std::sync::Arc;
    use std::time::Duration;

    /// There is no driver link on a non-Windows host, and pretending otherwise
    /// would make tests pass for a path that cannot exist.
    pub struct WindowsDriverClient;

    impl WindowsDriverClient {
        pub fn vhf_diagnostics(&mut self) -> Result<crate::driver_ipc::VhfDiagnostics, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn connect() -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn connect_sync() -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn open_overlapped(_path: &str) -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn open_sync(_path: &str) -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn is_overlapped(&self) -> bool {
            false
        }

        pub fn is_alive(&self) -> bool {
            false
        }

        pub fn is_present() -> Result<bool, DriverError> {
            Ok(false)
        }

        pub fn device_paths_for_diagnostics() -> Result<Vec<String>, DriverError> {
            Ok(Vec::new())
        }
    }

    impl DriverClient for WindowsDriverClient {
        fn info(&mut self) -> Result<DeviceInfo, DriverError> {
            Err(DriverError::NotInstalled)
        }
        fn next_frame(&mut self) -> Result<DriverFrame, DriverError> {
            Err(DriverError::NotInstalled)
        }
        fn state(&mut self) -> Result<DriverState, DriverError> {
            Err(DriverError::NotInstalled)
        }
        fn set_autonomous(&mut self, _enabled: bool) -> Result<(), DriverError> {
            Err(DriverError::NotInstalled)
        }
        fn set_topology(&mut self, _topology: TopologyKind) -> Result<(), DriverError> {
            Err(DriverError::NotInstalled)
        }
        fn descriptor(&mut self) -> Result<ReportDescriptor, DriverError> {
            Err(DriverError::NotInstalled)
        }
    }

    /// Non-Windows stub for [`OverlappedDriverWorker`].
    pub struct OverlappedDriverWorker {
        slot: Arc<LatestFrameSlot>,
    }

    impl OverlappedDriverWorker {
        pub fn start_default() -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn start(
            _poll_interval: Duration,
            _backoff_initial: Duration,
            _backoff_max: Duration,
        ) -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
        }

        pub fn slot(&self) -> &Arc<LatestFrameSlot> {
            &self.slot
        }

        pub fn latest_frame(&self) -> Option<DriverFrame> {
            self.slot.latest()
        }

        pub fn status(&self) -> WorkerStatus {
            WorkerStatus {
                state: ConnectionState::Stopped,
                ..Default::default()
            }
        }

        pub fn stop(&mut self) {}
    }
}

pub use imp::{OverlappedDriverWorker, WindowsDriverClient};

#[cfg(all(test, windows))]
pub(crate) use imp::interface_guid;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver_ipc::{DriverError, DriverFrame, FrameFlags};

    fn make_valid_frame(seq: u32, r: u8) -> DriverFrame {
        DriverFrame::new(
            seq,
            u64::from(seq) * 1000,
            false,
            FrameFlags::COMPLETE,
            vec![[r, 0, 0]; 63],
        )
        .expect("63 lamps is valid")
    }

    #[test]
    fn error_classification_distinguishes_benign_recoverable_and_fatal() {
        assert_eq!(
            classify_win32_error(259),
            ErrorSeverity::Benign,
            "ERROR_NO_MORE_ITEMS"
        );
        assert_eq!(
            classify_win32_error(1168),
            ErrorSeverity::Benign,
            "ERROR_NOT_FOUND"
        );

        assert_eq!(
            classify_win32_error(1),
            ErrorSeverity::Recoverable,
            "ERROR_INVALID_FUNCTION"
        );
        assert_eq!(
            classify_win32_error(5),
            ErrorSeverity::Recoverable,
            "ERROR_ACCESS_DENIED"
        );
        assert_eq!(
            classify_win32_error(87),
            ErrorSeverity::Recoverable,
            "ERROR_INVALID_PARAMETER"
        );
        assert_eq!(
            classify_win32_error(995),
            ErrorSeverity::Recoverable,
            "ERROR_OPERATION_ABORTED"
        );
        assert_eq!(classify_win32_error(0xDEAD), ErrorSeverity::Recoverable);

        assert_eq!(
            classify_win32_error(2),
            ErrorSeverity::Fatal,
            "ERROR_FILE_NOT_FOUND"
        );
        assert_eq!(
            classify_win32_error(6),
            ErrorSeverity::Fatal,
            "ERROR_INVALID_HANDLE"
        );
        assert_eq!(
            classify_win32_error(21),
            ErrorSeverity::Fatal,
            "ERROR_NOT_READY"
        );
        assert_eq!(
            classify_win32_error(31),
            ErrorSeverity::Fatal,
            "ERROR_GEN_FAILURE"
        );
        assert_eq!(
            classify_win32_error(1167),
            ErrorSeverity::Fatal,
            "ERROR_DEVICE_NOT_CONNECTED"
        );
    }

    #[test]
    fn latest_frame_slot_holds_latest_valid_frame_without_blocking() {
        let slot = LatestFrameSlot::new();
        assert!(slot.latest().is_none());

        // An uncommitted frame (frame_valid = false) must not be published.
        let invalid = make_valid_frame(0, 10);
        assert!(!invalid.frame_valid);
        assert!(!slot.publish(invalid));
        assert!(slot.latest().is_none());

        // Publish frame 1, then overwrite with frame 2 before consumer reads.
        assert!(slot.publish(make_valid_frame(1, 11)));
        assert!(slot.publish(make_valid_frame(2, 22)));

        let mut gen = 0u64;
        let got = slot
            .latest_if_newer(&mut gen)
            .expect("newer frame available");
        assert_eq!(got.frame_sequence, 2);
        assert_eq!(got.colors()[0], [22, 0, 0]);
        assert_eq!(gen, 2);

        // No new frame published -> latest_if_newer returns None.
        assert!(slot.latest_if_newer(&mut gen).is_none());
        // Non-destructive latest() still returns frame 2.
        assert_eq!(slot.latest().unwrap().frame_sequence, 2);
        // take_latest() consumes it.
        assert_eq!(slot.take_latest().unwrap().frame_sequence, 2);
        assert!(slot.latest().is_none());
        assert_eq!(slot.status().frames_received, 2);
    }

    #[test]
    fn reconnect_state_machine_backs_off_on_fatal_and_resets_on_connect() {
        let mut machine =
            ReconnectStateMachine::new(Duration::from_millis(50), Duration::from_millis(400));
        assert_eq!(machine.state(), ConnectionState::Disconnected);

        // Connect failure triggers exponential backoff.
        assert_eq!(machine.on_connect_failed(), Duration::from_millis(50));
        assert_eq!(
            machine.state(),
            ConnectionState::Reconnecting { attempt: 0 }
        );
        assert_eq!(machine.on_connect_failed(), Duration::from_millis(100));
        assert_eq!(machine.on_connect_failed(), Duration::from_millis(200));
        assert_eq!(machine.on_connect_failed(), Duration::from_millis(400));
        // Capped at max.
        assert_eq!(machine.on_connect_failed(), Duration::from_millis(400));

        // Successful connection resets attempt counter.
        machine.on_connected();
        assert_eq!(machine.state(), ConnectionState::Connected);
        assert_eq!(machine.attempt(), 0);

        // Benign and recoverable errors keep the connection alive.
        assert_eq!(machine.on_error(ErrorSeverity::Benign), None);
        assert_eq!(machine.on_error(ErrorSeverity::Recoverable), None);
        assert_eq!(machine.state(), ConnectionState::Connected);

        // Fatal error triggers reconnect from attempt 0.
        assert_eq!(
            machine.on_error(ErrorSeverity::Fatal),
            Some(Duration::from_millis(50))
        );
        assert_eq!(
            machine.state(),
            ConnectionState::Reconnecting { attempt: 0 }
        );

        machine.on_stop();
        assert_eq!(machine.state(), ConnectionState::Stopped);
    }

    #[test]
    fn enumerating_the_interface_never_panics_and_never_lies() {
        // Whether a driver is installed varies by machine, so this asserts the
        // shape of the answer rather than a particular outcome: enumeration must
        // either produce paths or an error, and connecting must either give a
        // real client or one of the two honest failures.
        match WindowsDriverClient::is_present() {
            Ok(true) => match WindowsDriverClient::connect() {
                Ok(client) => assert!(client.is_overlapped()),
                Err(error) => assert!(
                    matches!(
                        error,
                        DriverError::NotInstalled
                            | DriverError::Os(_)
                            | DriverError::RevisionMismatch { .. }
                    ),
                    "an unexpected error: {error}"
                ),
            },
            Ok(false) => match WindowsDriverClient::connect() {
                Ok(_) => panic!("enumeration said no device, yet connect succeeded"),
                Err(error) => assert!(
                    matches!(error, DriverError::NotInstalled),
                    "with no device present the answer must be NotInstalled, got {error}"
                ),
            },
            Err(error) => {
                // Enumeration itself failing is acceptable only as an OS error.
                assert!(matches!(error, DriverError::Os(_)), "{error}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_interface_guid_is_built_in_win32_memory_order() {
        let guid = interface_guid();
        let bytes = crate::driver_ipc::ioctl::DEVICE_INTERFACE_GUID;
        assert_eq!(guid.data1.to_le_bytes(), bytes[0..4]);
        assert_eq!(guid.data2.to_le_bytes(), bytes[4..6]);
        assert_eq!(guid.data3.to_le_bytes(), bytes[6..8]);
        assert_eq!(guid.data4, bytes[8..16]);
    }
}
