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
    pub fn is_fatal(&self) -> bool {
        matches!(self, TransportError::Disconnected(_))
    }
}
