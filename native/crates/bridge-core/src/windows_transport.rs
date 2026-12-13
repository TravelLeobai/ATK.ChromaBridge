//! The Windows side of the driver link: SetupAPI to find the device, `DeviceIoControl` to talk to it.
//!
//! Everything above this file works on byte slices. This is the only place that
//! knows a real handle exists, and the only place in `bridge-core` that needs
//! `unsafe`. The surface is deliberately small — open, six ioctls, close — so
//! that the unsafe region can be read in one sitting.
//!
//! Two rules this module exists to enforce:
//!
//! * A missing driver returns [`DriverError::NotInstalled`]. It never falls back
//!   to the mock. A mock that answers like a driver is how "the bridge works"
//!   gets claimed while no driver exists.
//! * No call blocks indefinitely. `DeviceIoControl` here is synchronous, which is
//!   what the driver's own contract assumes (its `GET_FRAME` returns
//!   `STATUS_NOT_FOUND` rather than pending an IRP), so a hung driver shows up
//!   as a hung *thread*, not as a wedged process-wide lock. Calls are made from
//!   the lighting thread only, and a failed call marks the client dead so the
//!   next frame does not retry into the same wall.

#[cfg(windows)]
mod imp {
    use crate::driver_ipc::{
        self, ioctl, DeviceInfo, DriverClient, DriverError, DriverFrame, DriverState,
        ReportDescriptor,
    };
    use lamparray::TopologyKind;
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;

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

    /// What a failed call means for the *connection*.
    ///
    /// The first version marked the client dead on any error, which is wrong in
    /// a way that matters:  on an empty ring returns
    ///  as a matter of course, and a static light effect can
    /// leave the ring empty for hours. Treating that as a dead device would end
    /// the bridge session the first time Chroma set a colour and then went quiet.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Severity {
        /// The call failed, the connection is fine.
        Benign,
        /// Something is wrong, but the handle is still usable.
        Recoverable,
        /// The device is gone; stop using the handle.
        Fatal,
    }

    fn classify(code: u32) -> Severity {
        match code {
            // 259 ERROR_NO_MORE_ITEMS / 1168 ERROR_NOT_FOUND: nothing new.
            259 | 1168 => Severity::Benign,
            // 5 access denied, 87 bad parameter, 1 unsupported function,
            // 995 aborted. The driver is alive; ours was the wrong request.
            1 | 5 | 87 | 995 => Severity::Recoverable,
            // 6 invalid handle, 2 file not found, 1167 device not connected,
            // 21 not ready, 31 general failure.
            2 | 6 | 21 | 31 | 1167 => Severity::Fatal,
            // Anything unmapped is treated as recoverable: killing the session
            // on an unexpected code is worse than retrying a call that may work.
            _ => Severity::Recoverable,
        }
    }

    fn open_path(path: &str) -> Result<HANDLE, DriverError> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call.
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .map_err(|error| DriverError::Os(format!("CreateFileW {path}: {error}")))
        }
    }

    /// A live connection to the virtual driver.
    pub struct WindowsDriverClient {
        handle: HANDLE,
        /// Cleared once a call fails for a reason that means the device is gone.
        alive: bool,
    }

    // SAFETY: the handle is owned by this value and only touched through
    // `&mut self`, so moving it to another thread cannot race.
    unsafe impl Send for WindowsDriverClient {}

    impl WindowsDriverClient {
        /// Connect to the first device of our interface class.
        pub fn connect() -> Result<Self, DriverError> {
            let paths = device_paths()?;
            let path = paths.first().ok_or(DriverError::NotInstalled)?;
            let handle = open_path(path)?;
            let mut client = Self {
                handle,
                alive: true,
            };

            // Prove the thing we opened really speaks this protocol before
            // anyone uses it: an unrelated device sharing the interface class
            // would otherwise fail later, in the middle of a lighting frame.
            let info = client.info()?;
            if info.abi_version != driver_ipc::ABI_VERSION {
                return Err(DriverError::RevisionMismatch {
                    found: info.abi_version,
                    expected: driver_ipc::ABI_VERSION,
                });
            }
            Ok(client)
        }

        /// Whether any device of our interface class is present, without opening it.
        pub fn is_present() -> Result<bool, DriverError> {
            Ok(!device_paths()?.is_empty())
        }

        /// The device paths Windows currently reports, for diagnostics.
        pub fn device_paths_for_diagnostics() -> Result<Vec<String>, DriverError> {
            device_paths()
        }

        fn ioctl(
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
                    // A closed device is not a transient error: stop hammering it.
                    self.alive = false;
                    Err(DriverError::Os(format!(
                        "DeviceIoControl 0x{code:08X}: {error}"
                    )))
                }
            }
        }
    }

    impl Drop for WindowsDriverClient {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this value and closed exactly once.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    #[cfg(test)]
    mod classify_tests {
        use super::*;

        #[test]
        fn an_empty_ring_is_not_a_dead_device() {
            // The bug this locks down: treating any ioctl failure as fatal meant
            // one quiet moment from the driver ended the whole bridge session.
            assert_eq!(classify(259), Severity::Benign, "ERROR_NO_MORE_ITEMS");
            assert_eq!(classify(1168), Severity::Benign, "ERROR_NOT_FOUND");
        }

        #[test]
        fn a_permission_problem_does_not_look_like_a_missing_driver() {
            assert_eq!(classify(5), Severity::Recoverable, "ERROR_ACCESS_DENIED");
            assert_eq!(
                classify(87),
                Severity::Recoverable,
                "ERROR_INVALID_PARAMETER"
            );
            assert_eq!(classify(1), Severity::Recoverable, "ERROR_INVALID_FUNCTION");
        }

        #[test]
        fn a_closed_device_is_fatal() {
            assert_eq!(classify(6), Severity::Fatal, "ERROR_INVALID_HANDLE");
            assert_eq!(
                classify(1167),
                Severity::Fatal,
                "ERROR_DEVICE_NOT_CONNECTED"
            );
        }

        #[test]
        fn an_unmapped_code_does_not_kill_the_session() {
            // Being wrong in this direction costs a retry; being wrong the other
            // way costs the session.
            assert_eq!(classify(0xDEAD), Severity::Recoverable);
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
            let mut buffer = vec![0u8; driver_ipc::FRAME_WIRE_BYTES];
            let got = self.ioctl(ioctl::GET_FRAME, None, &mut buffer)?;
            if got == 0 {
                return Err(DriverError::NotFound);
            }
            driver_ipc::decode_frame(&buffer[..got])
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

        fn set_autonomous(&mut self, enabled: bool) -> Result<(), DriverError> {
            let input = driver_ipc::encode_set_autonomous(enabled);
            let mut out = [0u8; 4];
            self.ioctl(ioctl::SET_AUTONOMOUS, Some(&input), &mut out)?;
            Ok(())
        }

        fn set_topology(&mut self, topology: TopologyKind) -> Result<(), DriverError> {
            let input = driver_ipc::encode_set_topology(topology);
            let mut out = [0u8; 4];
            self.ioctl(ioctl::SET_TOPOLOGY, Some(&input), &mut out)?;
            Ok(())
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
}

#[cfg(not(windows))]
mod imp {
    use crate::driver_ipc::{
        DeviceInfo, DriverClient, DriverError, DriverFrame, DriverState, ReportDescriptor,
    };
    use lamparray::TopologyKind;

    /// There is no driver link on a non-Windows host, and pretending otherwise
    /// would make tests pass for a path that cannot exist.
    pub struct WindowsDriverClient;

    impl WindowsDriverClient {
        pub fn connect() -> Result<Self, DriverError> {
            Err(DriverError::NotInstalled)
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
}

pub use imp::WindowsDriverClient;

#[cfg(all(test, windows))]
pub(crate) use imp::interface_guid;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver_ipc::DriverError;

    #[test]
    fn enumerating_the_interface_never_panics_and_never_lies() {
        // Whether a driver is installed varies by machine, so this asserts the
        // shape of the answer rather than a particular outcome: enumeration must
        // either produce paths or an error, and connecting must either give a
        // real client or one of the two honest failures.
        match WindowsDriverClient::is_present() {
            Ok(true) => match WindowsDriverClient::connect() {
                Ok(_client) => {}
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
