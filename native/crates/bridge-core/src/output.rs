//! Which write path a device is allowed to use, and why.
//!
//! Two output strategies exist because two very different protocols exist:
//!
//! * [`OutputStrategy::FullFrameStream`] — the batch colour command (`0x20`), one
//!   report per whole frame. This is what the vendor's own driver uses, and it
//!   makes spatial consistency free: every LED in a frame is written from the
//!   same instant.
//! * [`OutputStrategy::LegacyDiff`] — one report per LED, the only thing the
//!   older protocol offers. It exists for devices that cannot do better.
//!
//! The choice is not a preference. It is gated on a set of capabilities, each of
//! which needs its own evidence. A capability without evidence is false, and a
//! false capability means the safer path.

use serde::{Deserialize, Serialize};

/// Which strategy the engine will use for a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputStrategy {
    /// Whole frames through the batch colour command.
    FullFrameStream,
    /// One report per LED.
    LegacyDiff,
}

impl OutputStrategy {
    pub fn label(self) -> &'static str {
        match self {
            OutputStrategy::FullFrameStream => "full frame stream",
            OutputStrategy::LegacyDiff => "legacy per-LED diff",
        }
    }
}

/// Everything that has to be true before a device may be written to, and how it
/// was established.
///
/// Deliberately not a single linear enum: a device can have a confirmed identity
/// and an unconfirmed descriptor at the same time, and collapsing that into one
/// state loses the detail a support report needs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteGate {
    /// VID/PID or product string matched the model.
    pub identity_confirmed: bool,
    /// The HID report descriptor was read and its lengths match the model.
    pub descriptor_confirmed: bool,
    /// A report descriptor was read at all (weaker than confirmed).
    pub descriptor_read: bool,
    /// The firmware answered a version query.
    pub firmware_read: bool,
    /// The firmware version is in the range the protocol was documented for.
    pub firmware_compatible: bool,
    /// The batch command exists in the public driver for this family.
    pub protocol_discovered: bool,
    /// A single colour write was observed to take effect and to be lost on
    /// power cycle (i.e. it is volatile, not a flash write).
    pub volatile_write_verified: bool,
    /// Continuous frames were verified on real hardware.
    pub realtime_verified: bool,
    /// The endpoint declares room for a full frame report.
    pub endpoint_fits_frame: bool,
    /// The user switched writes on for this device.
    pub user_authorised: bool,
    /// The device is in its bootloader; nothing may be written.
    pub bootloader: bool,
}

impl WriteGate {
    /// The gate for a simulated device, where every capability is true by
    /// construction — and says so, because the simulator is not evidence.
    pub fn simulated() -> Self {
        Self {
            identity_confirmed: true,
            descriptor_confirmed: true,
            descriptor_read: true,
            firmware_read: true,
            firmware_compatible: true,
            protocol_discovered: true,
            volatile_write_verified: true,
            realtime_verified: true,
            endpoint_fits_frame: true,
            user_authorised: true,
            bootloader: false,
        }
    }

    /// True when any LED write at all is permitted.
    ///
    /// Note that `user_authorised` is necessary but not sufficient: the command
    /// to write has to be one this device is known to accept.
    pub fn allows_static_write(&self) -> bool {
        !self.bootloader
            && self.user_authorised
            && self.identity_confirmed
            && self.firmware_compatible
            && self.protocol_discovered
    }

    /// True when continuous whole-frame output is permitted.
    pub fn allows_realtime(&self) -> bool {
        self.allows_static_write()
            && self.descriptor_confirmed
            && self.endpoint_fits_frame
            && self.volatile_write_verified
            && self.realtime_verified
    }

    /// True when the engine may run *continuous* output on the per-LED path.
    ///
    /// Stricter than []: a single configuration write
    /// is one thing, repeating it at frame rate is another. If it is not known
    /// that colour writes are volatile, a loop of them could be hammering flash.
    pub fn allows_continuous_diff(&self) -> bool {
        self.allows_static_write() && self.volatile_write_verified
    }

    /// Pick the strategy.
    pub fn strategy(&self) -> OutputStrategy {
        if self.allows_realtime() {
            OutputStrategy::FullFrameStream
        } else {
            OutputStrategy::LegacyDiff
        }
    }

    /// Why the gate is where it is, for the UI and for logs.
    ///
    /// Returns the first missing capability in the order that matters, so the
    /// message tells the user the next thing to establish rather than a wall of
    /// `false`s.
    pub fn blocking_reason(&self) -> Option<String> {
        if self.bootloader {
            return Some("the device is in its bootloader; no lighting commands".into());
        }
        if !self.user_authorised {
            return Some("lighting writes are off for this device".into());
        }
        if !self.identity_confirmed {
            return Some("the device identity has not been confirmed".into());
        }
        if !self.firmware_compatible {
            return Some(if self.firmware_read {
                "this firmware version is outside the documented range".into()
            } else {
                "the firmware version could not be read".into()
            });
        }
        if !self.protocol_discovered {
            return Some("no lighting command is known for this device".into());
        }
        if !self.descriptor_confirmed {
            return Some("the HID report descriptor has not been confirmed".into());
        }
        if !self.endpoint_fits_frame {
            return Some("the endpoint is too small for a full frame report".into());
        }
        if !self.volatile_write_verified {
            return Some("it is not yet known whether a colour write is volatile".into());
        }
        if !self.realtime_verified {
            return Some("continuous frames have not been verified on this device".into());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_simulated_device_streams_frames() {
        let gate = WriteGate::simulated();
        assert_eq!(gate.strategy(), OutputStrategy::FullFrameStream);
        assert!(gate.blocking_reason().is_none());
    }

    #[test]
    fn an_empty_gate_allows_nothing() {
        let gate = WriteGate::default();
        assert!(!gate.allows_static_write());
        assert!(!gate.allows_realtime());
        assert_eq!(gate.strategy(), OutputStrategy::LegacyDiff);
        assert!(gate.blocking_reason().is_some());
    }

    #[test]
    fn a_known_device_without_realtime_verification_stays_on_the_diff_path() {
        let gate = WriteGate {
            identity_confirmed: true,
            firmware_compatible: true,
            protocol_discovered: true,
            user_authorised: true,
            descriptor_confirmed: true,
            endpoint_fits_frame: true,
            volatile_write_verified: true,
            realtime_verified: false,
            ..Default::default()
        };
        assert!(gate.allows_static_write(), "static writes are fine");
        assert!(!gate.allows_realtime(), "continuous output is not");
        assert_eq!(gate.strategy(), OutputStrategy::LegacyDiff);
        assert!(gate
            .blocking_reason()
            .expect("there is a reason")
            .contains("continuous frames"));
    }

    #[test]
    fn authorising_writes_does_not_bypass_the_evidence() {
        // --allow-write sets user_authorised. That alone must never be enough.
        let gate = WriteGate {
            user_authorised: true,
            ..Default::default()
        };
        assert!(!gate.allows_static_write());
        assert!(!gate.allows_realtime());
    }

    #[test]
    fn the_bootloader_blocks_everything_even_when_authorised() {
        let gate = WriteGate {
            bootloader: true,
            ..WriteGate::simulated()
        };
        assert!(!gate.allows_static_write());
        assert!(!gate.allows_realtime());
        assert!(gate
            .blocking_reason()
            .expect("there is a reason")
            .contains("bootloader"));
    }

    #[test]
    fn an_unconfirmed_descriptor_is_named_as_the_reason() {
        let gate = WriteGate {
            descriptor_confirmed: false,
            ..WriteGate::simulated()
        };
        assert_eq!(gate.strategy(), OutputStrategy::LegacyDiff);
        assert!(gate
            .blocking_reason()
            .expect("there is a reason")
            .contains("descriptor"));
    }

    #[test]
    fn a_small_endpoint_is_named_as_the_reason() {
        let gate = WriteGate {
            endpoint_fits_frame: false,
            ..WriteGate::simulated()
        };
        assert!(!gate.allows_realtime());
        assert!(gate
            .blocking_reason()
            .expect("there is a reason")
            .contains("too small"));
    }

    #[test]
    fn unverified_volatility_keeps_the_device_out_of_continuous_output() {
        let gate = WriteGate {
            volatile_write_verified: false,
            ..WriteGate::simulated()
        };
        assert!(!gate.allows_realtime());
        assert!(gate
            .blocking_reason()
            .expect("there is a reason")
            .contains("volatile"));
    }
}
