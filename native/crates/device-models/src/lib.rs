//! Device definitions.
//!
//! A device is described by JSON, not by code, so correcting a LED order or a
//! matrix coordinate after the hardware arrives is a text edit rather than a
//! rebuild. See `assets/devices/*.json`.
//!
//! Two rules keep this honest:
//!
//! 1. Every device definition carries an [`Evidence`] record saying where each
//!    parameter came from. Unverified parameters are allowed to exist — they are
//!    not allowed to look verified.
//! 2. The bridge never treats a definition as a measurement. The runtime
//!    capability report is the intersection of "what the model declares" and
//!    "what the board actually answered"; the UI shows both.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("device definition JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("device definition `{0}` is not valid: {1}")]
    Invalid(String, String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Where a parameter came from. Ordered from weakest to strongest so the two
/// values can be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Evidence {
    /// Invented for the model. Fine for a layout sketch, never for a PID.
    Assumed,
    /// Read from the vendor's marketing material or product listing.
    VendorPublished,
    /// Taken from another board in the same family and expected to carry over.
    FamilyReference,
    /// Confirmed on this exact board model.
    Measured,
}

impl Evidence {
    pub fn label(self) -> &'static str {
        match self {
            Evidence::Assumed => "assumed",
            Evidence::VendorPublished => "vendor published",
            Evidence::FamilyReference => "family reference",
            Evidence::Measured => "measured on hardware",
        }
    }

    pub fn is_measured(self) -> bool {
        self == Evidence::Measured
    }
}

/// How the host talks to the device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum Transport {
    /// The VIA-framed raw-HID collection: usage page 0xFF60, usage 0x61, 32-byte reports.
    AtkViaRawHid {
        vendor_id: u16,
        /// Empty when the exact product id is not yet known.
        #[serde(default)]
        product_ids: Vec<u16>,
        #[serde(default = "default_usage_page")]
        usage_page: u16,
        #[serde(default = "default_usage")]
        usage: u16,
        #[serde(default)]
        report_id: u8,
        #[serde(default = "default_frame_length")]
        frame_length: usize,
        /// USB product strings that identify this family, matched case-insensitively.
        #[serde(default)]
        product_string_hints: Vec<String>,
        /// USB manufacturer strings, matched case-insensitively.
        #[serde(default)]
        manufacturer_string_hints: Vec<String>,
    },
    /// A purely simulated device. Never presented to the user as hardware.
    Mock {
        /// Simulated frame round-trip time.
        #[serde(default = "default_latency_us")]
        base_latency_us: u64,
        /// Probability per report that the simulated link drops it, 0.0 to 1.0.
        #[serde(default)]
        drop_rate: f64,
    },
}

fn default_usage_page() -> u16 {
    0xff60
}
fn default_usage() -> u16 {
    0x61
}
fn default_frame_length() -> usize {
    32
}
fn default_latency_us() -> u64 {
    900
}

impl Transport {
    pub fn vendor_id(&self) -> Option<u16> {
        match self {
            Transport::AtkViaRawHid { vendor_id, .. } => Some(*vendor_id),
            Transport::Mock { .. } => None,
        }
    }

    pub fn is_mock(&self) -> bool {
        matches!(self, Transport::Mock { .. })
    }

    pub fn frame_length(&self) -> usize {
        match self {
            Transport::AtkViaRawHid { frame_length, .. } => *frame_length,
            Transport::Mock { .. } => 32,
        }
    }
}

/// One physical key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Key {
    /// Logical matrix row reported by `readKeyTravel(row, col)`.
    pub row: u8,
    /// Logical matrix column.
    pub col: u8,
    /// Layout identity, e.g. `Escape`, `KeyA`, `Space`. Used for mapping, not display.
    pub code: String,
    /// Text drawn on the preview.
    pub label: String,
    /// Position and size in key units (1.0 = one 19.05 mm key), origin top-left.
    pub x: f32,
    pub y: f32,
    #[serde(default = "one")]
    pub w: f32,
    #[serde(default = "one")]
    pub h: f32,
    /// LED index for the upper light position, if the device has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub led_upper: Option<u16>,
    /// LED index for the lower light position, if the device has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub led_lower: Option<u16>,
}

fn one() -> f32 {
    1.0
}

impl Key {
    /// Every LED index this key owns, upper first.
    pub fn leds(&self) -> impl Iterator<Item = u16> + '_ {
        self.led_upper.into_iter().chain(self.led_lower)
    }
}

/// How a key's two light positions relate on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LedTopology {
    /// One LED per key, centred.
    Single,
    /// Two LEDs per key, one above the switch stem and one below.
    VerticalDual,
    /// Two LEDs per key, side by side (some 60% boards use left/right pipes).
    HorizontalDual,
}

impl LedTopology {
    pub fn planes(self) -> usize {
        match self {
            LedTopology::Single => 1,
            LedTopology::VerticalDual | LedTopology::HorizontalDual => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LedTopology::Single => "single LED",
            LedTopology::VerticalDual => "dual LED, vertical",
            LedTopology::HorizontalDual => "dual LED, horizontal",
        }
    }
}

/// Whether the board can accept a real-time per-LED stream at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RealtimeLighting {
    /// A dedicated streaming command exists and has been confirmed on hardware.
    Supported,
    /// Plausible, untested. The bridge will not use it without an explicit opt-in.
    Unverified,
    /// The protocol only offers per-key configuration writes. Streaming would be
    /// repeated configuration writes at a rate that risks flash wear.
    Unsupported,
}

/// Declared lighting capabilities. These are claims; [`crate::DeviceModel::runtime_capabilities`]
/// narrows them further using what the board actually reported.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lighting {
    pub led_count: u16,
    pub led_topology: LedTopology,
    /// Byte order the board expects inside one LED write.
    #[serde(default = "rgb_order")]
    pub channel_order: String,
    /// Largest frame rate the *protocol* can sustain, from measurement or estimate.
    pub max_update_rate_hz: u16,
    pub realtime: RealtimeLighting,
    /// Does a lighting write survive a replug without an explicit save?
    pub persistent: bool,
    /// Is there a separate flash-commit command that lighting writes must not reach?
    #[serde(default)]
    pub requires_explicit_save: bool,
    /// Evidence for the LED count and its ordering.
    pub evidence: Evidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

fn rgb_order() -> String {
    "rgb".to_string()
}

/// The physical and logical shape of the board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub rows: u8,
    pub cols: u8,
    /// Width in key units, used to scale the preview.
    pub width_u: f32,
    /// Evidence for the matrix dimensions.
    pub matrix_evidence: Evidence,
    /// Evidence for the product id.
    pub product_id_evidence: Evidence,
}

/// A complete device definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceModel {
    pub schema_version: u32,
    pub id: String,
    pub display_name: String,
    pub vendor: String,
    /// Free-text, shown in the UI. Keep it short; long prose belongs in docs/.
    #[serde(default)]
    pub summary: String,
    pub transport: Transport,
    pub identity: Identity,
    pub lighting: Lighting,
    pub keys: Vec<Key>,
    /// Anything still unverified, listed explicitly so the UI can show it.
    #[serde(default)]
    pub pending_verification: Vec<String>,
}

impl DeviceModel {
    /// Parse and validate one definition.
    pub fn from_json(text: &str) -> Result<Self, ModelError> {
        let model: DeviceModel = serde_json::from_str(text)?;
        model.validate()?;
        Ok(model)
    }

    pub fn validate(&self) -> Result<(), ModelError> {
        let invalid = |message: String| Err(ModelError::Invalid(self.id.clone(), message));

        if self.keys.is_empty() {
            return invalid("has no keys".into());
        }
        if self.identity.rows == 0 || self.identity.cols == 0 {
            return invalid("matrix dimensions must be non-zero".into());
        }

        let mut matrix = std::collections::BTreeSet::new();
        let mut codes = std::collections::BTreeSet::new();
        let mut leds = std::collections::BTreeSet::new();
        for key in &self.keys {
            if key.row >= self.identity.rows || key.col >= self.identity.cols {
                return invalid(format!(
                    "key {} ({}, {}) is outside the {}x{} matrix",
                    key.code, key.row, key.col, self.identity.rows, self.identity.cols
                ));
            }
            if !matrix.insert((key.row, key.col)) {
                return invalid(format!(
                    "matrix position ({}, {}) is used twice",
                    key.row, key.col
                ));
            }
            if !codes.insert(key.code.clone()) {
                return invalid(format!("key code `{}` is used twice", key.code));
            }
            for led in key.leds() {
                if led >= self.lighting.led_count {
                    return invalid(format!(
                        "key {} claims LED {led} but led_count is {}",
                        key.code, self.lighting.led_count
                    ));
                }
                if !leds.insert(led) {
                    return invalid(format!("LED {led} is claimed by more than one key"));
                }
            }
        }

        let declared = self.lighting.led_count as usize;
        if leds.len() != declared {
            return invalid(format!(
                "{} of {} declared LEDs are assigned to a key; the rest have no physical owner",
                leds.len(),
                declared
            ));
        }

        let planes = self.lighting.led_topology.planes();
        let per_key = self
            .keys
            .iter()
            .map(|key| key.leds().count())
            .collect::<std::collections::BTreeSet<_>>();
        if per_key.len() > 1 {
            return invalid("keys disagree on how many LEDs they own".into());
        }
        if per_key.first().copied().unwrap_or(0) != planes {
            return invalid(format!(
                "topology declares {planes} plane(s) but keys own {:?} LED(s)",
                per_key
            ));
        }

        Ok(())
    }

    /// Keys ordered for display: by row, then by horizontal position.
    pub fn keys_in_reading_order(&self) -> Vec<&Key> {
        let mut keys: Vec<&Key> = self.keys.iter().collect();
        keys.sort_by(|a, b| {
            a.y.partial_cmp(&b.y)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
        });
        keys
    }

    pub fn key_by_code(&self, code: &str) -> Option<&Key> {
        self.keys.iter().find(|key| key.code == code)
    }

    pub fn key_at(&self, row: u8, col: u8) -> Option<&Key> {
        self.keys
            .iter()
            .find(|key| key.row == row && key.col == col)
    }

    /// LED index to `(key, plane)`.
    pub fn led_owner(&self, led: u16) -> Option<(&Key, usize)> {
        for key in &self.keys {
            if key.led_upper == Some(led) {
                return Some((key, 0));
            }
            if key.led_lower == Some(led) {
                return Some((key, 1));
            }
        }
        None
    }

    pub fn is_mock(&self) -> bool {
        self.transport.is_mock()
    }

    /// What the model claims, paired with how strongly it is supported.
    pub fn capability_report(&self) -> Vec<Capability> {
        let transport_evidence = match &self.transport {
            Transport::AtkViaRawHid { product_ids, .. } if product_ids.is_empty() => {
                Evidence::FamilyReference
            }
            Transport::AtkViaRawHid { .. } => self.identity.product_id_evidence,
            Transport::Mock { .. } => Evidence::Assumed,
        };

        vec![
            Capability {
                id: "device.enumerate".into(),
                value: format!(
                    "VID 0x{:04x} / usage page 0x{:04x}:0x{:02x}",
                    self.transport.vendor_id().unwrap_or(0),
                    default_usage_page(),
                    default_usage()
                ),
                evidence: transport_evidence,
            },
            Capability {
                id: "device.matrix".into(),
                value: format!("{}x{}", self.identity.rows, self.identity.cols),
                evidence: self.identity.matrix_evidence,
            },
            Capability {
                id: "lighting.leds".into(),
                value: format!(
                    "{} LEDs, {}",
                    self.lighting.led_count,
                    self.lighting.led_topology.label()
                ),
                evidence: self.lighting.evidence,
            },
            Capability {
                id: "lighting.realtime".into(),
                value: match self.lighting.realtime {
                    RealtimeLighting::Supported => "supported".to_string(),
                    RealtimeLighting::Unverified => "unverified".to_string(),
                    RealtimeLighting::Unsupported => {
                        "unsupported (per-key writes only)".to_string()
                    }
                },
                evidence: self.lighting.evidence,
            },
            Capability {
                id: "lighting.max-rate".into(),
                value: format!("{} Hz", self.lighting.max_update_rate_hz),
                evidence: self.lighting.evidence,
            },
            Capability {
                id: "lighting.persistence".into(),
                value: if self.lighting.persistent {
                    "persists without an explicit save".to_string()
                } else {
                    "RAM only; requires explicit save".to_string()
                },
                evidence: self.lighting.evidence,
            },
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capability {
    pub id: String,
    pub value: String,
    pub evidence: Evidence,
}

// ---------------------------------------------------------------------------
// loading
// ---------------------------------------------------------------------------

/// The FUZZY63 V2 definition, compiled in so a fresh install is useful before
/// any file has been written to disk.
pub const BUILTIN_FUZZY63_V2: &str =
    include_str!("../../../../assets/devices/velota-fuzzy63-v2.json");
/// A simulated copy of the same board, so the preview works with no hardware.
pub const BUILTIN_FUZZY63_V2_MOCK: &str =
    include_str!("../../../../assets/devices/velota-fuzzy63-v2-mock.json");

pub fn builtin_models() -> Result<Vec<DeviceModel>, ModelError> {
    Ok(vec![
        DeviceModel::from_json(BUILTIN_FUZZY63_V2)?,
        DeviceModel::from_json(BUILTIN_FUZZY63_V2_MOCK)?,
    ])
}

/// Where user overrides live: `%LOCALAPPDATA%\ATK.ChromaBridge\devices`.
pub fn user_device_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ATK.ChromaBridge").join("devices")
}

/// Built-ins, overridden by any JSON file in `dir` with the same `id`.
///
/// A broken user file never removes a built-in: the failure is reported and the
/// built-in definition stays available.
pub fn load_models(dir: Option<&Path>) -> (Vec<DeviceModel>, Vec<ModelError>) {
    let mut by_id: BTreeMap<String, DeviceModel> = BTreeMap::new();
    let mut errors = Vec::new();

    match builtin_models() {
        Ok(models) => {
            for model in models {
                by_id.insert(model.id.clone(), model);
            }
        }
        Err(error) => errors.push(error),
    }

    if let Some(dir) = dir {
        if dir.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
                .map(|read| read.filter_map(|e| e.ok()).map(|e| e.path()).collect())
                .unwrap_or_default();
            entries.sort();
            for path in entries {
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                match std::fs::read_to_string(&path)
                    .map_err(ModelError::from)
                    .and_then(|text| DeviceModel::from_json(&text))
                {
                    Ok(model) => {
                        by_id.insert(model.id.clone(), model);
                    }
                    Err(error) => errors.push(ModelError::Invalid(
                        path.display().to_string(),
                        error.to_string(),
                    )),
                }
            }
        }
    }

    let mut models: Vec<DeviceModel> = by_id.into_values().collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    (models, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_definitions_are_valid() {
        let models = builtin_models().expect("built-in definitions must parse");
        assert_eq!(models.len(), 2);
        for model in &models {
            model
                .validate()
                .unwrap_or_else(|e| panic!("{}: {e}", model.id));
        }
    }

    #[test]
    fn fuzzy63_v2_declares_its_uncertainty() {
        let model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        assert_eq!(model.keys.len(), 63);
        assert_eq!(model.lighting.led_count, 126);
        // Documented in the vendor driver, never exercised on this board.
        assert_eq!(model.lighting.realtime, RealtimeLighting::Unverified);
        // A product id taken from the vendor's device table is evidence, but not
        // the same evidence as reading it off the connected board.
        match &model.transport {
            Transport::AtkViaRawHid {
                product_ids,
                vendor_id,
                ..
            } => {
                assert_eq!(*vendor_id, 0x373B, "ATK's vendor id");
                assert_eq!(
                    product_ids,
                    &vec![0x12A6],
                    "the vendor table names this PID"
                );
                // The PID has been read off a connected board (see the model's
                // evidence field); what remains uncertain is the lighting model.
                assert_eq!(model.identity.product_id_evidence, Evidence::Measured);
                assert_eq!(
                    model.lighting.evidence,
                    Evidence::Assumed,
                    "the LED model is still an assumption"
                );
            }
            _ => panic!("FUZZY63 V2 must use the ATK raw-HID transport"),
        }
        assert!(!model.pending_verification.is_empty());
    }

    #[test]
    fn out_of_matrix_key_is_rejected() {
        let mut model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        model.keys[0].col = 99;
        assert!(model.validate().is_err());
    }

    #[test]
    fn duplicate_led_ownership_is_rejected() {
        let mut model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        let first = model.keys[0].led_upper.unwrap();
        model.keys[1].led_upper = Some(first);
        assert!(model.validate().is_err());
    }

    #[test]
    fn led_owner_round_trips() {
        let model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        let key = &model.keys[0];
        let upper = key.led_upper.unwrap();
        let (owner, plane) = model.led_owner(upper).unwrap();
        assert_eq!(owner.code, key.code);
        assert_eq!(plane, 0);
    }
}
