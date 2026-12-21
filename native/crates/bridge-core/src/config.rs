//! Persisted settings.
//!
//! One JSON file, written atomically, versioned by `schema`. Everything the UI
//! can change lives here so the bridge host can be restarted without losing
//! state, and so a support report can carry the exact configuration.

use lighting_engine::{ColorSettings, DualLedMode, SampleRegion, SpatialMapping, TargetFps};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const SCHEMA: u32 = 1;
pub const FILE_NAME: &str = "settings.json";

fn default_budget() -> usize {
    // 126 LEDs is a full frame. Sending every LED every frame at 30 FPS would be
    // 3780 reports/s, which the configuration endpoint cannot take. The budget
    // caps a frame at what one frame interval can actually absorb, and the
    // remainder rides on the next frame.
    24
}

/// Which keyboard the bridge should drive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSelection {
    /// `hardware` or `simulated`.
    pub backend: String,
    pub model_id: String,
    /// HID interface path when `backend` is `hardware`; empty means "pick the first match".
    pub hid_path: Option<String>,
    /// Reconnect automatically when the handle dies.
    pub auto_reconnect: bool,
}

impl Default for DeviceSelection {
    fn default() -> Self {
        Self {
            backend: "simulated".into(),
            model_id: "velota-fuzzy63-v2-mock".into(),
            hid_path: None,
            auto_reconnect: true,
        }
    }
}

impl DeviceSelection {
    pub fn is_simulated(&self) -> bool {
        self.backend != "hardware"
    }
}

/// Where the colours come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    /// Nothing; the board is left alone.
    Off,
    /// A single colour.
    Static,
    /// A generated animation, for testing the pipeline without a screen.
    TestPattern,
    /// Chroma data, if a backend can provide it.
    Chroma,
    /// Local screen capture.
    Screen,
    /// Colours relayed from the Windows LampArray virtual driver.
    ///
    /// This is the shipping path: Chroma writes to the virtual HID device, the
    /// driver hands the frames over, and they go to the board untouched.
    LampArray,
    UsbLampArray,
    /// The same source backed by the mock driver, for software tests on a
    /// machine without the signed driver. Reports itself simulated.
    LampArrayMock,
    /// Recorded frames replayed from a JSON file (software test).
    Replay,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Off => "off",
            SourceKind::Static => "static colour",
            SourceKind::TestPattern => "test pattern",
            SourceKind::Chroma => "Razer Chroma",
            SourceKind::Screen => "screen capture",
            SourceKind::UsbLampArray => "RP2040-Zero USB",
            SourceKind::LampArray => "lamp array",
            SourceKind::LampArrayMock => "lamp array (mock)",
            SourceKind::Replay => "replay",
        }
    }

    pub fn all() -> [SourceKind; 9] {
        [
            SourceKind::Off,
            SourceKind::Static,
            SourceKind::TestPattern,
            SourceKind::Chroma,
            SourceKind::Screen,
            SourceKind::LampArray,
            SourceKind::UsbLampArray,
            SourceKind::LampArrayMock,
            SourceKind::Replay,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceSettings {
    pub kind: SourceKind,
    /// 0xRRGGBB.
    pub static_color: u32,
    /// Which monitor index to sample; 0 is the primary.
    pub monitor: usize,
    /// Crop within the monitor, normalised.
    pub region: SampleRegion,
    /// Where on the board that crop lands.
    pub mapping: SpatialMapping,
    /// Reuse of the last good frame when capture stalls, in milliseconds.
    pub stale_after_ms: u64,
    /// JSON file of recorded frames for `SourceKind::Replay`.
    pub replay_path: String,
}

impl Default for SourceSettings {
    fn default() -> Self {
        Self {
            kind: SourceKind::TestPattern,
            static_color: 0x3d7bff,
            monitor: 0,
            region: SampleRegion::FULL,
            mapping: SpatialMapping::Grid {
                region: SampleRegion::FULL,
                margin: 0.02,
            },
            stale_after_ms: 500,
            replay_path: String::new(),
        }
    }
}

/// Default priority multiplier for the main key LEDs (upper light position).
pub const DEFAULT_MAIN_KEY_WEIGHT: f32 = 1.0;
/// Default priority multiplier for the ambient/accent LEDs (lower light position).
pub const DEFAULT_AMBIENT_WEIGHT: f32 = 0.5;
/// Upper bound a hand-edited weight is clamped to.
pub const MAX_LED_WEIGHT: f32 = 4.0;

/// Relative write priority of each LED class when the budget cannot cover a
/// whole frame.
///
/// Priority score = squared RGB change × the class weight, so a main-key LED
/// with the same change as an ambient LED is written first as long as
/// `main-key > ambient`. A weight of 0 keeps the class in the queue but below
/// every class with a positive weight. Both weights are clamped to
/// `0.0..=4.0`; non-finite values fall back to the defaults.
///
/// The class itself is derived from the device model (see
/// `bridge-core::engine::classify_frame_led`): a key's `ledUpper` LED is a
/// main-key LED, its `ledLower` LED is an ambient/accent LED, and an LED not
/// owned by any key is ambient as well.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct LightingWeights {
    pub main_key: f32,
    pub ambient: f32,
}

impl Default for LightingWeights {
    fn default() -> Self {
        Self {
            main_key: DEFAULT_MAIN_KEY_WEIGHT,
            ambient: DEFAULT_AMBIENT_WEIGHT,
        }
    }
}

impl LightingWeights {
    /// The weight actually used by the engine, sanitised for hand-edited JSON.
    pub fn main_key_weight(&self) -> f32 {
        sanitize_weight(self.main_key, DEFAULT_MAIN_KEY_WEIGHT)
    }

    pub fn ambient_weight(&self) -> f32 {
        sanitize_weight(self.ambient, DEFAULT_AMBIENT_WEIGHT)
    }
}

fn sanitize_weight(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, MAX_LED_WEIGHT)
    } else {
        fallback
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingSettings {
    pub target_fps: TargetFps,
    pub color: ColorSettings,
    pub dual_led: DualLedMode,
    /// Maximum LED reports one frame may spend.
    pub write_budget: usize,
    /// Send every LED every frame instead of a diff. Only useful for diagnosis.
    pub full_frame: bool,
    /// Per-class priority weights for the per-LED write budget.
    /// Missing from older settings files; defaults keep the old ordering on
    /// single-LED boards and favour main keys on dual-LED boards.
    pub weights: LightingWeights,
    pub enabled: bool,
}

impl Default for LightingSettings {
    fn default() -> Self {
        Self {
            target_fps: TargetFps::Fps30,
            color: ColorSettings::default(),
            dual_led: DualLedMode::SameColor,
            write_budget: default_budget(),
            full_frame: false,
            weights: LightingWeights::default(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub launch_at_login: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    /// Release control (restore the board's own effect) when the bridge exits.
    pub release_on_exit: bool,
    /// Ask the board to stop showing its own effect while the bridge runs.
    pub disable_native_effect: bool,
    pub log_level: String,
    /// Unlocks writes the policy otherwise refuses. Off by default, and it stays
    /// off until the on-device checklist has been run.
    pub experimental: bool,
    /// Run a real HID write outside the lighting channel. Only for the CLI.
    pub allow_non_lighting_writes: bool,
    /// True once the user finished the first-run setup/flash wizard.
    #[serde(default)]
    pub onboarding_done: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            start_minimized: false,
            close_to_tray: true,
            release_on_exit: true,
            disable_native_effect: false,
            log_level: "info".into(),
            experimental: false,
            allow_non_lighting_writes: false,
            onboarding_done: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiagnosticsSettings {
    pub record_traffic: bool,
    pub recording_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema: u32,
    pub device: DeviceSelection,
    pub source: SourceSettings,
    pub lighting: LightingSettings,
    pub general: GeneralSettings,
    pub diagnostics: DiagnosticsSettings,
    #[serde(default)]
    pub ha: crate::ha_sink::HaConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            device: DeviceSelection::default(),
            source: SourceSettings::default(),
            lighting: LightingSettings::default(),
            general: GeneralSettings::default(),
            diagnostics: DiagnosticsSettings::default(),
            ha: crate::ha_sink::HaConfig::default(),
        }
    }
}

fn settings_path_in(dir: &Path) -> PathBuf {
    dir.join(FILE_NAME)
}

/// `%LOCALAPPDATA%\ATK.ChromaBridge\`
pub fn default_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ATK.ChromaBridge")
}

impl Settings {
    /// Load, or fall back to defaults while keeping the old file out of the way.
    ///
    /// A corrupt settings file must not stop the bridge: it is renamed to
    /// `settings.json.corrupt-<n>` and defaults are used.
    pub fn load_or_default(dir: &Path) -> (Self, Option<String>) {
        let path = settings_path_in(dir);
        if !path.is_file() {
            return (Self::default(), None);
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => (settings.migrate(), None),
                Err(error) => {
                    let backup = path.with_extension("json.corrupt");
                    let _ = std::fs::rename(&path, &backup);
                    (
                        Self::default(),
                        Some(format!(
                            "{error}; the previous file was moved to {}",
                            backup.display()
                        )),
                    )
                }
            },
            Err(error) => (Self::default(), Some(error.to_string())),
        }
    }

    /// Clamp values a hand-edited file might have got wrong.
    pub fn migrate(mut self) -> Self {
        if self.schema > SCHEMA {
            self.schema = SCHEMA;
        }
        self.lighting.write_budget = self.lighting.write_budget.clamp(1, 512);
        self.lighting.weights.main_key = self.lighting.weights.main_key_weight();
        self.lighting.weights.ambient = self.lighting.weights.ambient_weight();
        self.lighting.color.brightness = self.lighting.color.brightness.clamp(0.0, 2.0);
        self.lighting.color.saturation = self.lighting.color.saturation.clamp(0.0, 4.0);
        self.lighting.color.gamma = self.lighting.color.gamma.clamp(0.4, 2.6);
        self.lighting.color.smoothing = self.lighting.color.smoothing.clamp(0.0, 0.95);
        self.lighting.color.output_gain = self.lighting.color.output_gain.clamp(0.0, 6.0);
        self.lighting.color.lower_gain = self.lighting.color.lower_gain.clamp(0.0, 2.0);
        self.lighting.color.black_floor = self.lighting.color.black_floor.min(60);
        self.lighting.color.denoise = self.lighting.color.denoise.min(20);
        self.ha = self.ha.clamped();
        self.source.region = SampleRegion::new(
            self.source.region.x,
            self.source.region.y,
            self.source.region.w.clamp(0.01, 1.0),
            self.source.region.h.clamp(0.01, 1.0),
        );
        self
    }

    /// Write atomically: a partial file is worse than no file.
    pub fn save(&self, dir: &Path) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = settings_path_in(dir);
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temporary, &path)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_json() {
        let settings = Settings::default();
        let text = serde_json::to_string_pretty(&settings).unwrap();
        let parsed: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, settings);
    }

    #[test]
    fn a_corrupt_file_is_moved_aside_not_fatal() {
        let dir = std::env::temp_dir().join("atkbridge-settings-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "{ not json").unwrap();

        let (settings, error) = Settings::load_or_default(&dir);
        assert_eq!(settings.schema, SCHEMA);
        assert!(error.is_some());
        assert!(dir.join("settings.json.corrupt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hand_edited_values_are_clamped() {
        let mut settings = Settings::default();
        settings.lighting.write_budget = 100_000;
        settings.lighting.color.gamma = 0.0;
        settings.lighting.color.smoothing = 4.0;
        let migrated = settings.migrate();
        assert_eq!(migrated.lighting.write_budget, 512);
        assert!(migrated.lighting.color.gamma >= 0.4);
        assert!(migrated.lighting.color.smoothing <= 0.95);
    }

    #[test]
    fn save_then_load_returns_the_same_settings() {
        let dir = std::env::temp_dir().join("atkbridge-settings-save");
        let _ = std::fs::remove_dir_all(&dir);
        let mut settings = Settings::default();
        settings.source.kind = SourceKind::Screen;
        settings.lighting.target_fps = TargetFps::Fps60;
        settings.save(&dir).unwrap();

        let (loaded, error) = Settings::load_or_default(&dir);
        assert!(error.is_none());
        assert_eq!(loaded.source.kind, SourceKind::Screen);
        assert_eq!(loaded.lighting.target_fps, TargetFps::Fps60);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lighting_weights_default_to_main_keys_first_and_serialize_kebab_case() {
        let settings = Settings::default();
        assert_eq!(settings.lighting.weights.main_key, 1.0);
        assert_eq!(settings.lighting.weights.ambient, 0.5);
        assert!(
            settings.lighting.weights.main_key > settings.lighting.weights.ambient,
            "the default must favour main keys"
        );

        let value = serde_json::to_value(&settings).unwrap();
        let weights = &value["lighting"]["weights"];
        assert_eq!(weights["main-key"], 1.0);
        assert_eq!(weights["ambient"], 0.5);
        assert!(weights.get("main_key").is_none());
    }

    #[test]
    fn an_old_settings_file_without_weights_still_loads() {
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value["lighting"]
            .as_object_mut()
            .unwrap()
            .remove("weights")
            .expect("the default serialisation has weights");
        let text = serde_json::to_string(&value).unwrap();

        let parsed: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.lighting.weights, LightingWeights::default());
        assert_eq!(parsed.lighting.write_budget, default_budget());
    }

    #[test]
    fn partially_specified_weights_keep_the_other_default() {
        let text = r#"{ "schema": 1, "lighting": { "weights": { "main-key": 2.0 } } }"#;
        let parsed: Settings = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.lighting.weights.main_key, 2.0);
        assert_eq!(parsed.lighting.weights.ambient, DEFAULT_AMBIENT_WEIGHT);
    }

    #[test]
    fn weights_a_hand_edited_file_got_wrong_are_clamped() {
        let mut settings = Settings::default();
        settings.lighting.weights.main_key = 100.0;
        settings.lighting.weights.ambient = -3.0;
        let migrated = settings.clone().migrate();
        assert_eq!(migrated.lighting.weights.main_key, MAX_LED_WEIGHT);
        assert_eq!(migrated.lighting.weights.ambient, 0.0);

        settings.lighting.weights.main_key = f32::NAN;
        settings.lighting.weights.ambient = f32::INFINITY;
        let migrated = settings.migrate();
        assert_eq!(migrated.lighting.weights.main_key, DEFAULT_MAIN_KEY_WEIGHT);
        assert_eq!(migrated.lighting.weights.ambient, DEFAULT_AMBIENT_WEIGHT);
    }

    #[test]
    fn simulated_is_the_default_so_a_fresh_install_shows_light() {
        let settings = Settings::default();
        assert!(settings.device.is_simulated());
        assert_ne!(settings.source.kind, SourceKind::Off);
        assert!(settings.lighting.enabled);
    }
}


