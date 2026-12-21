//! The bridge core: settings, sources, the frame loop and the IPC contract.
//!
//! This crate holds no Win32 and no WinUI. It is the part that can be tested on
//! any machine, which is the whole reason the app and the host are separate.

pub mod config;
pub mod connection;
pub mod driver_ipc;
pub mod engine;
pub mod ha_sink;
pub mod ipc;
pub mod output;
pub mod rp2040_flash;
pub mod sources;
mod usb_lamp;
pub mod velota_output;
pub mod windows_transport;

pub use config::{
    DeviceSelection, DiagnosticsSettings, GeneralSettings, LightingSettings, Settings, SourceKind,
    SourceSettings,
};
pub use connection::SessionProvider;
pub use engine::{
    make_source, policy_for, simulated_bridge, Bridge, BridgeStatus, Metrics, TickOutcome,
};
pub use ipc::{DeviceEntry, Preview, PreviewKey, Request, Response};
pub use sources::{Source, SourceOutput, SourceStatus};
pub use velota_output::{BoundedTestMode, BoundedTestStatus};

/// The version string the host reports to the app.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
