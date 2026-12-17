//! Transport-level errors, shared by the real and simulated backends.

use std::fmt;

#[derive(Debug)]
pub enum TransportError {
    /// The device did not answer within the timeout.
    Timeout { command: u8, timeout_ms: u64 },
    /// The handle is gone: unplugged, or the board re-enumerated.
    Disconnected(String),
    /// The policy refused this frame before it reached the wire.
    Refused(String),
    /// Windows reported an error.
    Os(String),
    /// The reply did not match the request.
    Protocol(String),
    /// The device reported itself busy, or the caller asked it to.
    Busy,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Timeout {
                command,
                timeout_ms,
            } => {
                write!(
                    f,
                    "no reply to command 0x{command:02x} within {timeout_ms} ms"
                )
            }
            TransportError::Disconnected(message) => write!(f, "device disconnected: {message}"),
            TransportError::Refused(message) => write!(f, "refused by policy: {message}"),
            TransportError::Os(message) => write!(f, "win32: {message}"),
            TransportError::Protocol(message) => write!(f, "protocol: {message}"),
            TransportError::Busy => write!(f, "device busy"),
        }
    }
}

impl std::error::Error for TransportError {}

impl TransportError {
    /// True when the open handle can no longer be used: the device was
    /// unplugged, re-enumerated, or the handle died across a system sleep.
    ///
    /// Windows surfaces most of these as `Os(...)` with the Win32 message in
    /// the string (`ERROR_DEVICE_NOT_CONNECTED`, `ERROR_INVALID_HANDLE`, ...).
    /// The message is matched rather than the error code because the HID
    /// layer wraps it in text; the classification is deliberately conservative
    /// and only accepts errors that cannot mean anything but "this handle is
    /// gone". Access-denied and timeouts are left recoverable: another
    /// application holding the keyboard must not trigger a reconnect storm.
    pub fn is_device_gone(&self) -> bool {
        match self {
            TransportError::Disconnected(_) => true,
            TransportError::Os(message) => os_message_is_device_gone(message),
            _ => false,
        }
    }

    /// Kept for callers that want the old name. A fatal transport error is
    /// exactly a lost handle: timeouts and policy refusals stay recoverable.
    pub fn is_fatal(&self) -> bool {
        self.is_device_gone()
    }
}

fn os_message_is_device_gone(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    const NEEDLES: &[&str] = &[
        // Win32 text for 1167, 1617, 2, 6, 21, 31, and the generic "removed".
        "device is not connected",
        "device has been removed",
        "device was removed",
        "device is not ready",
        "device attached to the system is not functioning",
        "handle is invalid",
        "system cannot find the file specified",
        // HRESULT spellings of the same codes (0x80070000 | win32).
        "800704d4", // ERROR_DEVICE_NOT_CONNECTED (1167)
        "80070651", // ERROR_DEVICE_REMOVED (1617)
        "80070002", // ERROR_FILE_NOT_FOUND (2)
        "80070006", // ERROR_INVALID_HANDLE (6)
        "80070015", // ERROR_NOT_READY (21)
        "8007001f", // ERROR_GEN_FAILURE (31)
        // Symbolic names, in case a caller formatted the code that way.
        "error_device_not_connected",
        "error_device_removed",
        "error_invalid_handle",
        "error_file_not_found",
        "error_not_ready",
        "error_gen_failure",
    ];
    NEEDLES.iter().any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_is_device_gone() {
        assert!(TransportError::Disconnected("unplugged".into()).is_device_gone());
        assert!(TransportError::Disconnected("unplugged".into()).is_fatal());
    }

    #[test]
    fn windows_removed_messages_are_device_gone() {
        for text in [
            "WriteFile: The device is not connected. (0x800704D4)",
            "GetOverlappedResult: The device has been removed. (0x80070651)",
            "WriteFile: The handle is invalid. (0x80070006)",
            "ReadFile: The system cannot find the file specified. (0x80070002)",
            "WriteFile: A device attached to the system is not functioning. (0x8007001F)",
            "WriteFile: ERROR_DEVICE_NOT_CONNECTED",
        ] {
            assert!(
                TransportError::Os(text.into()).is_device_gone(),
                "{text} must classify as a lost handle"
            );
        }
    }

    #[test]
    fn timeouts_refusals_busy_and_protocol_errors_stay_recoverable() {
        for error in [
            TransportError::Timeout {
                command: 0x20,
                timeout_ms: 120,
            },
            TransportError::Refused("policy".into()),
            TransportError::Busy,
            TransportError::Protocol("bad reply".into()),
            TransportError::Os("WriteFile: The parameter is incorrect. (0x80070057)".into()),
        ] {
            assert!(
                !error.is_device_gone(),
                "{error:?} must not be treated as a lost handle"
            );
        }
    }
}
