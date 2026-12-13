//! ATK HID transport layer.
//!
//! ```text
//! discovery  ── pick a collection that matches a device model
//! transport  ── move one 32-byte report and return one reply   (real | mock)
//! session    ── policy, rate limit, retries, statistics
//! record     ── capture traffic to JSONL and replay it later
//! ```
//!
//! Nothing above this crate knows whether a keyboard exists: [`transport::Transport`]
//! is the only seam, and [`mock::MockTransport`] implements the same protocol
//! against simulated state.

pub mod discovery;
pub mod error;
pub mod mock;
pub mod record;
pub mod session;
pub mod transport;

#[cfg(windows)]
pub mod win;

pub use error::TransportError;
pub use session::{AtkSession, AtkStatus, SessionInfo, SessionStats};

/// Which backend a `DeviceSelection` refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    /// A real HID collection.
    Hardware,
    /// The protocol-accurate simulator.
    Simulated,
}

impl Backend {
    pub fn is_simulated(self) -> bool {
        self == Backend::Simulated
    }

    pub fn label(self) -> &'static str {
        match self {
            Backend::Hardware => "hardware",
            Backend::Simulated => "simulated",
        }
    }
}
