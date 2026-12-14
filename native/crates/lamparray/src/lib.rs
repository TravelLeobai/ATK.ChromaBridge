//! HID LampArray (usage page 0x59) — the standard Windows Dynamic Lighting speaks.
//!
//! This crate is the device contract, not a device. It defines:
//!
//! * the usage IDs and values from the HID Lighting and Illumination page;
//! * a report descriptor builder for a keyboard-shaped array;
//! * parsers and builders for the six report collections a host uses;
//! * the staged-to-committed frame model that `LampUpdateComplete` drives;
//! * the two topologies this project needs (63 logical keys, 126 LEDs).
//!
//! Usage IDs are taken from HUTRR84 (Lighting and Illumination page) rather than
//! from memory: the first draft of this module used 0x40/0x42/0x70 for the
//! update reports, which is wrong — those are 0x50, 0x60 and 0x70, and mixing
//! them up produces a descriptor that enumerates but never receives a colour.

pub mod descriptor;
pub mod frame;
pub mod protocol;
pub mod topology;

pub use descriptor::DescriptorBuilder;
pub use frame::{FrameStore, UpdateOutcome};
pub use protocol::{LampUpdate, ReportError};
pub use topology::{Topology, TopologyKind};

/// The HID usage page for Lighting and Illumination.
pub const USAGE_PAGE_LIGHTING: u16 = 0x59;

/// Usage IDs within [`USAGE_PAGE_LIGHTING`], per HUTRR84 table 1.
pub mod usage {
    pub const LAMP_ARRAY: u16 = 0x01;
    pub const LAMP_ARRAY_ATTRIBUTES_REPORT: u16 = 0x02;
    pub const LAMP_COUNT: u16 = 0x03;
    pub const BOUNDING_BOX_WIDTH: u16 = 0x04;
    pub const BOUNDING_BOX_HEIGHT: u16 = 0x05;
    pub const BOUNDING_BOX_DEPTH: u16 = 0x06;
    pub const LAMP_ARRAY_KIND: u16 = 0x07;
    pub const MIN_UPDATE_INTERVAL: u16 = 0x08;

    pub const LAMP_ATTRIBUTES_REQUEST_REPORT: u16 = 0x20;
    pub const LAMP_ID: u16 = 0x21;
    pub const LAMP_ATTRIBUTES_RESPONSE_REPORT: u16 = 0x22;
    pub const POSITION_X: u16 = 0x23;
    pub const POSITION_Y: u16 = 0x24;
    pub const POSITION_Z: u16 = 0x25;
    pub const LAMP_PURPOSES: u16 = 0x26;
    pub const UPDATE_LATENCY: u16 = 0x27;
    pub const RED_LEVEL_COUNT: u16 = 0x28;
    pub const GREEN_LEVEL_COUNT: u16 = 0x29;
    pub const BLUE_LEVEL_COUNT: u16 = 0x2A;
    pub const INTENSITY_LEVEL_COUNT: u16 = 0x2B;
    pub const IS_PROGRAMMABLE: u16 = 0x2C;

    pub const LAMP_MULTI_UPDATE_REPORT: u16 = 0x50;
    pub const RED_UPDATE_CHANNEL: u16 = 0x51;
    pub const GREEN_UPDATE_CHANNEL: u16 = 0x52;
    pub const BLUE_UPDATE_CHANNEL: u16 = 0x53;
    pub const INTENSITY_UPDATE_CHANNEL: u16 = 0x54;
    pub const LAMP_UPDATE_FLAGS: u16 = 0x55;

    pub const LAMP_RANGE_UPDATE_REPORT: u16 = 0x60;
    pub const LAMP_ID_START: u16 = 0x61;
    pub const LAMP_ID_END: u16 = 0x62;

    pub const LAMP_ARRAY_CONTROL_REPORT: u16 = 0x70;
    pub const AUTONOMOUS_MODE: u16 = 0x71;

    /// `InputBinding` (0x2D) ties a lamp to the key that generates it.
    pub const INPUT_BINDING: u16 = 0x2D;
}

/// `LampArrayKind` values (§3.6.1). Only the ones this project can plausibly be
/// are named; others are carried as raw numbers so an unknown kind round-trips.
pub mod kind {
    pub const KEYBOARD: u8 = 0x01;
    pub const MOUSE: u8 = 0x02;
    pub const PERIPHERAL: u8 = 0x04;
    pub const LAMP: u8 = 0x0B;

    pub fn name(value: u8) -> &'static str {
        match value {
            KEYBOARD => "keyboard",
            MOUSE => "mouse",
            PERIPHERAL => "peripheral",
            LAMP => "lamp",
            _ => "other",
        }
    }
}

/// `LampPurposes` bits (§3.5.4).
pub mod purpose {
    /// Lamp is part of a control the user interacts with.
    pub const CONTROL: u16 = 1 << 0;
    /// Decorative accent lights.
    pub const ACCENT: u16 = 1 << 1;
    /// Branding, logos.
    pub const BRANDING: u16 = 1 << 2;
    /// Indicates device state.
    pub const STATUS: u16 = 1 << 3;
    /// Illuminates what is around the device.
    pub const ILLUMINATION: u16 = 1 << 4;
    /// Presence indicator.
    pub const PRESENCE: u16 = 1 << 5;

    /// What a key backlight is: it both belongs to a control and accents it.
    pub const KEY_BACKLIGHT: u16 = CONTROL | ACCENT;

    pub fn describe(bits: u16) -> String {
        let mut names = Vec::new();
        for (bit, label) in [
            (CONTROL, "control"),
            (ACCENT, "accent"),
            (BRANDING, "branding"),
            (STATUS, "status"),
            (ILLUMINATION, "illumination"),
            (PRESENCE, "presence"),
        ] {
            if bits & bit != 0 {
                names.push(label);
            }
        }
        if names.is_empty() {
            "none".to_string()
        } else {
            names.join("+")
        }
    }
}

/// Report IDs this device uses.
///
/// Distinct IDs per report type keep the host from having to guess which
/// collection a 100-byte output report belongs to.
pub mod report_id {
    pub const ATTRIBUTES: u8 = 0x01;
    pub const ATTRIBUTES_REQUEST: u8 = 0x02;
    pub const ATTRIBUTES_RESPONSE: u8 = 0x03;
    pub const MULTI_UPDATE: u8 = 0x04;
    pub const RANGE_UPDATE: u8 = 0x05;
    pub const CONTROL: u8 = 0x06;
}
