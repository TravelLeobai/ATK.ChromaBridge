//! Reopening the hardware session after a system resume or a USB hotplug.
//!
//! The engine owns the state machine (see [`crate::engine::Bridge::maintain_connection`]);
//! this module is the seam it uses to ask for a fresh handle. The host supplies
//! the real implementation (HID discovery -> open -> identify -> verify_target);
//! tests supply a fake that counts attempts or returns simulated sessions.
//!
//! The trait deliberately returns an already-identified [`AtkSession`]: a
//! provider that only opened the handle and skipped identification would let
//! the engine believe it was recovered while the write gate still had no
//! firmware evidence.

use crate::config::Settings;
use atk_hid::AtkSession;

/// Strategy for re-discovering and reopening the configured device.
pub trait SessionProvider: Send {
    /// Discover the device, open the configuration collection, identify it and
    /// verify that the open handle still points at the expected collection.
    ///
    /// Called only while the bridge has no session (after a lost handle, a
    /// failed post-resume probe, or a failed start-up open). It must not return
    /// a guessed or substitute device: an error keeps the bridge disconnected
    /// and reports the reason in the status.
    fn reopen(&mut self) -> Result<AtkSession, String>;

    /// Keep the provider's copy of the settings in step with `apply_settings`
    /// (for example when the preferred HID path changes). The default is a
    /// no-op for providers that hold no settings.
    fn update_settings(&mut self, _settings: &Settings) {}
}
