//! Where colours come from.
//!
//! A source answers one question: what colour should each key be right now?
//! It never touches the device and never knows the LED count — that separation
//! is what lets the same Chroma or screen source drive any future board.
//!
//! Every source declares whether it is real or simulated, and the UI shows that
//! verbatim. A simulated screen must never be able to pass itself off as a
//! captured one.

use crate::driver_ipc::{self, DriverClient, DriverError};
use capture_backend::Sampler;
use device_models::DeviceModel;
use lighting_engine::FrameLayout;
use lighting_engine::{DualLedMode, Rgb8, SampleRegion, SpatialMapping};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Failed(String),
}

/// One frame's worth of source colour, already key-indexed.
#[derive(Debug, Clone, Default)]
pub struct SourceOutput {
    /// One colour per key, index-aligned with `DeviceModel::keys`.
    pub per_key: Vec<Rgb8>,
    /// Optional `(top, bottom)` per key, for the split dual-LED modes.
    pub bands: Option<Vec<(Rgb8, Rgb8)>>,
    /// Short human-readable note, e.g. "1920x1080, 0.41 ms".
    pub detail: String,
}

impl SourceOutput {
    pub fn uniform(color: Rgb8, key_count: usize) -> Self {
        Self {
            per_key: vec![color; key_count],
            bands: None,
            detail: String::new(),
        }
    }

    pub fn black(key_count: usize) -> Self {
        Self::uniform(Rgb8::BLACK, key_count)
    }
}

/// What a source reports about itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceStatus {
    pub name: String,
    pub kind: String,
    pub available: bool,
    pub simulated: bool,
    pub reason: Option<String>,
    pub detail: String,
    /// Measured sample cost of the most recent frame, milliseconds.
    pub sample_ms: f32,
    pub samples: u64,
    pub errors: u64,
}

pub trait Source: Send {
    fn name(&self) -> &str;
    /// Produce colours for every key.
    fn sample(
        &mut self,
        model: &DeviceModel,
        mapping: &SpatialMapping,
        dual_led: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError>;
    fn status(&self) -> SourceStatus;
    fn is_simulated(&self) -> bool;
}

fn wants_bands(mode: DualLedMode) -> bool {
    matches!(mode, DualLedMode::VerticalSplit | DualLedMode::ScreenBands)
}

// ---------------------------------------------------------------------------
// off
// ---------------------------------------------------------------------------

pub struct OffSource {
    samples: u64,
}

impl OffSource {
    pub fn new() -> Self {
        Self { samples: 0 }
    }
}

impl Default for OffSource {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for OffSource {
    fn name(&self) -> &str {
        "off"
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        _mapping: &SpatialMapping,
        _dual_led: DualLedMode,
        _now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        self.samples += 1;
        Ok(SourceOutput::black(model.keys.len()))
    }

    fn status(&self) -> SourceStatus {
        SourceStatus {
            name: "off".into(),
            kind: "off".into(),
            available: true,
            simulated: false,
            reason: None,
            detail: "the board keeps whatever it is showing".into(),
            sample_ms: 0.0,
            samples: self.samples,
            errors: 0,
        }
    }

    fn is_simulated(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// static
// ---------------------------------------------------------------------------

pub struct StaticSource {
    color: Rgb8,
    samples: u64,
}

impl StaticSource {
    pub fn new(color: Rgb8) -> Self {
        Self { color, samples: 0 }
    }

    pub fn set_color(&mut self, color: Rgb8) {
        self.color = color;
    }
}

impl Source for StaticSource {
    fn name(&self) -> &str {
        "static colour"
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        _mapping: &SpatialMapping,
        _dual_led: DualLedMode,
        _now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        self.samples += 1;
        let mut output = SourceOutput::uniform(self.color, model.keys.len());
        output.detail = format!(
            "#{:02x}{:02x}{:02x}",
            self.color.r, self.color.g, self.color.b
        );
        Ok(output)
    }

    fn status(&self) -> SourceStatus {
        SourceStatus {
            name: "static colour".into(),
            kind: "static".into(),
            available: true,
            simulated: false,
            reason: None,
            detail: format!(
                "#{:02x}{:02x}{:02x}",
                self.color.r, self.color.g, self.color.b
            ),
            sample_ms: 0.0,
            samples: self.samples,
            errors: 0,
        }
    }

    fn is_simulated(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// test pattern
// ---------------------------------------------------------------------------

/// A generated animation. Its purpose is to make the whole pipeline — including
/// the HID write path — observable without a screen or a keyboard.
pub struct TestPatternSource {
    start: Instant,
    samples: u64,
    last_ms: f32,
}

impl TestPatternSource {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            samples: 0,
            last_ms: 0.0,
        }
    }
}

impl Default for TestPatternSource {
    fn default() -> Self {
        Self::new()
    }
}

fn hue_color(hue: f32, value: f32) -> Rgb8 {
    let h = hue.rem_euclid(1.0) * 6.0;
    let sector = h.floor() as i32;
    let fraction = h - sector as f32;
    let value = value.clamp(0.0, 1.0);
    let (r, g, b) = match sector.rem_euclid(6) {
        0 => (1.0, fraction, 0.0),
        1 => (1.0 - fraction, 1.0, 0.0),
        2 => (0.0, 1.0, fraction),
        3 => (0.0, 1.0 - fraction, 1.0),
        4 => (fraction, 0.0, 1.0),
        _ => (1.0, 0.0, 1.0 - fraction),
    };
    Rgb8::new(
        (r * value * 255.0) as u8,
        (g * value * 255.0) as u8,
        (b * value * 255.0) as u8,
    )
}

impl Source for TestPatternSource {
    fn name(&self) -> &str {
        "test pattern"
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        _mapping: &SpatialMapping,
        dual_led: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        let started = Instant::now();
        self.samples += 1;
        let time = now.saturating_duration_since(self.start).as_secs_f32();

        let width = model.identity.width_u.max(1.0);
        let height = 5.0f32;
        let mut per_key = Vec::with_capacity(model.keys.len());
        for key in &model.keys {
            let u = (key.x + key.w / 2.0) / width;
            let v = (key.y + key.h / 2.0) / height;
            // A travelling wave plus a vertical ramp: motion is obvious at a
            // glance, and a frozen frame is obvious too.
            let hue = u * 0.8 + time * 0.12;
            let value = 0.25 + 0.75 * (0.5 + 0.5 * (time * 2.0 - v * 3.0).sin());
            per_key.push(hue_color(hue, value));
        }

        let bands = if wants_bands(dual_led) {
            Some(
                model
                    .keys
                    .iter()
                    .map(|key| {
                        let v = (key.y + key.h / 2.0) / height;
                        let hue = (key.x + key.w / 2.0) / width * 0.8 + time * 0.12;
                        (
                            hue_color(hue, 1.0 - v * 0.6),
                            hue_color(hue + 0.08, 0.3 + v * 0.5),
                        )
                    })
                    .collect(),
            )
        } else {
            None
        };

        self.last_ms = started.elapsed().as_secs_f32() * 1e3;
        Ok(SourceOutput {
            per_key,
            bands,
            detail: format!("{:.1} s elapsed", time),
        })
    }

    fn status(&self) -> SourceStatus {
        SourceStatus {
            name: "test pattern".into(),
            kind: "test-pattern".into(),
            available: true,
            simulated: true,
            reason: None,
            detail: "generated, not measured from anything".into(),
            sample_ms: self.last_ms,
            samples: self.samples,
            errors: 0,
        }
    }

    fn is_simulated(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// screen
// ---------------------------------------------------------------------------

/// Screen sampling: per-key regions come from the mapping, the sampler returns
/// their average colours.
pub struct ScreenSource {
    sampler: Box<dyn Sampler>,
    samples: u64,
    last_ms: f32,
    errors: u64,
    last_detail: String,
    /// Reuse the previous colours when sampling fails briefly, so a UAC prompt
    /// or a monitor wake does not blank the keyboard.
    last_good: Option<SourceOutput>,
    stale_after_ms: u64,
    last_good_at: Option<Instant>,
}

impl ScreenSource {
    pub fn new(sampler: Box<dyn Sampler>, stale_after_ms: u64) -> Self {
        Self {
            sampler,
            samples: 0,
            last_ms: 0.0,
            errors: 0,
            last_detail: String::new(),
            last_good: None,
            stale_after_ms,
            last_good_at: None,
        }
    }

    pub fn sampler(&mut self) -> &mut dyn Sampler {
        self.sampler.as_mut()
    }

    fn regions_for(
        model: &DeviceModel,
        mapping: &SpatialMapping,
        bands: bool,
    ) -> Vec<SampleRegion> {
        let mut regions = Vec::with_capacity(model.keys.len() * if bands { 2 } else { 1 });
        for (index, key) in model.keys.iter().enumerate() {
            let region = mapping.region_of(index, key, model.identity.width_u);
            if bands {
                let half = region.h / 2.0;
                regions.push(SampleRegion::new(region.x, region.y, region.w, half));
                regions.push(SampleRegion::new(region.x, region.y + half, region.w, half));
            } else {
                regions.push(region);
            }
        }
        regions
    }
}

impl Source for ScreenSource {
    fn name(&self) -> &str {
        if self.sampler.is_simulated() {
            // The label has to carry the truth: a fallback to the simulator is
            // still a fallback, and the UI shows this string verbatim.
            "screen capture (simulated)"
        } else {
            "screen capture"
        }
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        mapping: &SpatialMapping,
        dual_led: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        let started = Instant::now();
        self.samples += 1;
        let bands = wants_bands(dual_led);
        let regions = Self::regions_for(model, mapping, bands);

        match self.sampler.sample(&regions) {
            Ok(colors) => {
                self.last_ms = started.elapsed().as_secs_f32() * 1e3;
                let output = if bands {
                    let mut per_key = Vec::with_capacity(model.keys.len());
                    let mut pairs = Vec::with_capacity(model.keys.len());
                    for index in 0..model.keys.len() {
                        let top = colors.get(index * 2).copied().unwrap_or(Rgb8::BLACK);
                        let bottom = colors.get(index * 2 + 1).copied().unwrap_or(Rgb8::BLACK);
                        per_key.push(top.lerp(bottom, 0.5));
                        pairs.push((top, bottom));
                    }
                    SourceOutput {
                        per_key,
                        bands: Some(pairs),
                        detail: format!("{} regions, {:.2} ms", regions.len(), self.last_ms),
                    }
                } else {
                    SourceOutput {
                        per_key: colors,
                        bands: None,
                        detail: format!("{} regions, {:.2} ms", regions.len(), self.last_ms),
                    }
                };
                self.last_detail = output.detail.clone();
                self.last_good = Some(output.clone());
                self.last_good_at = Some(now);
                Ok(output)
            }
            Err(error) => {
                self.errors += 1;
                self.last_detail = error.to_string();
                match (&self.last_good, self.last_good_at) {
                    (Some(frame), Some(at))
                        if now.saturating_duration_since(at).as_millis() as u64
                            <= self.stale_after_ms =>
                    {
                        let mut frame = frame.clone();
                        frame.detail = format!("stale ({error})");
                        Ok(frame)
                    }
                    _ => Err(SourceError::Failed(error.to_string())),
                }
            }
        }
    }

    fn status(&self) -> SourceStatus {
        // Ask the sampler, do not assume. A GPU failure falls back to the
        // simulator, and reporting that as real capture would be a lie the user
        // cannot see through.
        let simulated = self.sampler.is_simulated();
        let reason = if self.errors > 0 {
            Some(self.last_detail.clone())
        } else if simulated {
            Some("the GPU sampler did not start; colours are generated".into())
        } else {
            None
        };

        SourceStatus {
            name: self.name().into(),
            kind: "screen".into(),
            available: simulated || self.errors == 0 || self.last_good.is_some(),
            simulated,
            reason,
            detail: self.last_detail.clone(),
            sample_ms: self.last_ms,
            samples: self.samples,
            errors: self.errors,
        }
    }

    fn is_simulated(&self) -> bool {
        self.sampler.is_simulated()
    }
}

// ---------------------------------------------------------------------------
// replay
// ---------------------------------------------------------------------------

/// Replays recorded frames from a JSON array of frames, each an array of
/// `[r, g, b]` triples in key order (63 or 126 entries). Software test only;
/// reports itself simulated.
pub struct ReplaySource {
    frames: Vec<Vec<[u8; 3]>>,
    path: String,
    index: usize,
    started: Option<Instant>,
    period: Duration,
    samples: u64,
    detail: String,
}

impl ReplaySource {
    pub fn new(path: String) -> Self {
        let mut detail = String::from("waiting for the first replay step");
        let frames = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Vec<Vec<[u8; 3]>>>(&text) {
                Ok(frames) => {
                    detail = format!("{} recorded frames from {path}", frames.len());
                    frames
                }
                Err(error) => {
                    detail = format!("replay file did not parse: {error}");
                    Vec::new()
                }
            },
            Err(error) => {
                detail = format!("replay file could not be read: {error}");
                Vec::new()
            }
        };
        Self {
            frames,
            path,
            index: 0,
            started: None,
            period: Duration::from_millis(100),
            samples: 0,
            detail,
        }
    }
}

impl Source for ReplaySource {
    fn name(&self) -> &str {
        "replay"
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        _mapping: &SpatialMapping,
        _dual_led: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        self.samples += 1;
        if self.frames.is_empty() {
            return Ok(SourceOutput::black(model.keys.len()));
        }
        let start = *self.started.get_or_insert(now);
        let step = now.saturating_duration_since(start).as_millis()
            / self.period.as_millis().max(1);
        self.index = (step as usize) % self.frames.len();
        let frame = &self.frames[self.index];
        let per_key = if frame.len() == model.keys.len() {
            frame.iter().map(|c| Rgb8::from_array(*c)).collect()
        } else {
            vec![Rgb8::BLACK; model.keys.len()]
        };
        self.detail = format!(
            "replay frame {}/{} ({})",
            self.index + 1,
            self.frames.len(),
            self.path
        );
        Ok(SourceOutput {
            per_key,
            bands: None,
            detail: self.detail.clone(),
        })
    }

    fn status(&self) -> SourceStatus {
        SourceStatus {
            name: "replay".into(),
            kind: "replay".into(),
            available: !self.frames.is_empty(),
            simulated: true,
            reason: if self.frames.is_empty() {
                Some(self.detail.clone())
            } else {
                None
            },
            detail: self.detail.clone(),
            sample_ms: 0.0,
            samples: self.samples,
            errors: 0,
        }
    }

    fn is_simulated(&self) -> bool {
        true
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use capture_backend::MockSampler;
    use device_models::{DeviceModel, BUILTIN_FUZZY63_V2};

    fn model() -> DeviceModel {
        DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap()
    }

    #[test]
    fn test_pattern_fills_every_key_and_moves() {
        let model = model();
        let mut source = TestPatternSource::new();
        let mapping = SpatialMapping::Uniform {
            region: SampleRegion::FULL,
        };
        let first = source
            .sample(&model, &mapping, DualLedMode::SameColor, Instant::now())
            .unwrap();
        assert_eq!(first.per_key.len(), model.keys.len());
        assert!(first.bands.is_none());

        let later = source
            .sample(
                &model,
                &mapping,
                DualLedMode::SameColor,
                Instant::now() + std::time::Duration::from_millis(500),
            )
            .unwrap();
        assert_ne!(first.per_key, later.per_key);
    }

    #[test]
    fn split_modes_request_bands() {
        let model = model();
        let mut source = TestPatternSource::new();
        let mapping = SpatialMapping::Uniform {
            region: SampleRegion::FULL,
        };
        let output = source
            .sample(&model, &mapping, DualLedMode::VerticalSplit, Instant::now())
            .unwrap();
        assert_eq!(output.bands.unwrap().len(), model.keys.len());
    }

    #[test]
    fn screen_source_samples_two_regions_per_key_when_splitting() {
        let model = model();
        let mut source = ScreenSource::new(Box::new(MockSampler::new()), 500);
        let mapping = SpatialMapping::Grid {
            region: SampleRegion::FULL,
            margin: 0.02,
        };
        let output = source
            .sample(&model, &mapping, DualLedMode::VerticalSplit, Instant::now())
            .unwrap();
        assert_eq!(output.per_key.len(), model.keys.len());
        let bands = output.bands.unwrap();
        assert_eq!(bands.len(), model.keys.len());
        // The simulated field darkens downwards, so top and bottom must differ.
        assert_ne!(bands[0].0, bands[0].1);
    }

    #[test]
    fn off_source_is_black() {
        let model = model();
        let mut source = OffSource::new();
        let output = source
            .sample(
                &model,
                &SpatialMapping::Uniform {
                    region: SampleRegion::FULL,
                },
                DualLedMode::SameColor,
                Instant::now(),
            )
            .unwrap();
        assert!(output.per_key.iter().all(|c| *c == Rgb8::BLACK));
    }
}

/// What makes one snapshot different from another.
///
/// Sequence numbers restart when a device instance is recreated, so the epoch
/// belongs in the key. Until ABI v2 carries an epoch this holds a placeholder
/// that cannot collide with a real one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SnapshotKey {
    device_epoch: u64,
    topology_version: u32,
    sequence: u32,
    state_sequence: u32,
    control_state: u16,
}

impl SnapshotKey {
    fn of(frame: &crate::driver_ipc::DriverFrame) -> Self {
        Self {
            device_epoch: u64::from(frame.device_epoch),
            topology_version: frame.topology_version,
            sequence: frame.frame_sequence,
            state_sequence: frame.state_sequence,
            control_state: frame.control_state,
        }
    }
}

/// LampArray frames relayed from the virtual HID driver.
///
/// This is the source the whole project exists for: Chroma (or anything else
/// speaking standard LampArray) writes colours to the virtual driver, the driver
/// hands them to this process, and they are forwarded to the board unchanged.
///
/// The colours arrive in *logical lamp* order and are turned into physical LED
/// order by , which uses . This type
/// only reshapes the physical frame into the per-key form the engine expects, so
/// there is exactly one place in the codebase that knows about planes.
pub struct LampArrayFrames {
    client: Box<dyn DriverClient>,
    frames: u64,
    samples: u64,
    errors: u64,
    detail: String,
    available: bool,
    reason: Option<String>,
    last_colours: Vec<Rgb8>,
    /// Identity of the last snapshot we acted on.
    ///
    /// GET_FRAME is a non-destructive snapshot read: the same frame comes back
    /// until the driver commits a new one, so "the same frame again" is normal
    /// and must not be pushed to the board twice. The key is not the sequence
    /// alone - a driver restart (or a topology change) starts counting again at
    /// 1, and sequence 1 of a new epoch is a different frame, not a repeat.
    ///
    ///  and  join this key once ABI v2 lands;
    /// keeping the key in one struct means that is a one-line change rather
    /// than a hunt through the module.
    last_snapshot: Option<SnapshotKey>,
    repeated_snapshot_reads: u64,
    /// Device epoch of the last frame we saw; a change means a driver restart.
    last_epoch: Option<u32>,
    /// When a new frame last arrived, for the stale check.
    last_new_at: Option<Instant>,
    /// Backed by the mock driver (software tests only).
    mock: bool,
    /// Retry connecting when the driver is missing (real driver sources only).
    auto_reconnect: bool,
    retry_at: Option<Instant>,
}

impl LampArrayFrames {
    pub fn new(mut client: Box<dyn DriverClient>) -> Self {
        let mut available = true;
        let mut reason = None;
        let mut detail = String::from("waiting for the first frame");

        // Ask once, at construction, whether the driver is there at all. Saying
        // "no frames yet" when the driver is absent would be a lie the UI would
        // repeat to the user.
        match client.info() {
            Ok(info) => {
                detail = format!("driver ABI {}, {} lamps", info.abi_version, info.lamp_count);
            }
            Err(error) => {
                available = false;
                reason = Some(format!("the LampArray driver is not available: {error}"));
                detail = reason.clone().unwrap_or_default();
            }
        }

        // Say once, at startup, whether the driver answered. The UI shows this
        // too, but the log is what a support report will contain.
        if available {
            tracing::info!(detail = %detail, "lamp array source ready");
        } else {
            tracing::warn!(reason = %reason.clone().unwrap_or_default(), "lamp array source unavailable");
        }

        Self {
            client,
            frames: 0,
            samples: 0,
            errors: 0,
            detail,
            available,
            reason,
            last_colours: Vec::new(),
            last_snapshot: None,
            repeated_snapshot_reads: 0,
            last_epoch: None,
            last_new_at: None,
            mock: false,
            auto_reconnect: false,
            retry_at: None,
        }
    }

    /// A source backed by the mock driver, for tests and for demonstrating the
    /// pipeline before the driver can be installed. Never used for a real board:
    /// the engine's write gate is what decides whether anything is sent.
    pub fn mock() -> Self {
        let mut source = Self::new(Box::new(driver_ipc::MockDriverClient::default()));
        source.mock = true;
        source
    }

    /// Retry connecting every couple of seconds while the driver is missing,
    /// so the source picks the device up again once it is back.
    pub fn with_reconnect(mut self) -> Self {
        self.auto_reconnect = true;
        self
    }

    /// Frames relayed so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// How many snapshot reads returned a frame we had already rendered.
    ///
    /// This counts reads, not lights: it says nothing about how many effects
    /// Chroma produced, only that the driver's newest frame had not changed.
    pub fn repeated_snapshot_reads(&self) -> u64 {
        self.repeated_snapshot_reads
    }
}

impl Source for LampArrayFrames {
    fn name(&self) -> &str {
        "lamp array"
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        _mapping: &SpatialMapping,
        _dual_led: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        self.samples += 1;

        if !self.available {
            if self.auto_reconnect && self.retry_at.map_or(true, |at| now >= at) {
                self.retry_at = Some(now + Duration::from_secs(2));
                match crate::windows_transport::WindowsDriverClient::connect() {
                    Ok(client) => {
                        self.client = Box::new(client);
                        self.available = true;
                        self.reason = None;
                        self.last_snapshot = None;
                        self.last_new_at = None;
                        tracing::info!("lamp array source reconnected");
                    }
                    Err(error) => {
                        self.reason =
                            Some(format!("waiting for the virtual LampArray driver: {error}"));
                        self.detail = self.reason.clone().unwrap_or_default();
                    }
                }
            }
            if !self.available {
                return Err(SourceError::Unavailable(
                    self.reason.clone().unwrap_or_else(|| self.detail.clone()),
                ));
            }
        }

        match self.client.next_frame() {
            Ok(frame) if frame.lamp_count() != 63 && frame.lamp_count() != 126 => {
                self.errors += 1;
                self.detail = format!("driver reported an unknown topology: {} lamps", frame.lamp_count());
                return Err(SourceError::Failed(self.detail.clone()));
            }
            Ok(frame) if !frame.frame_valid => {
                self.detail = "waiting for the first frame".into();
                return Err(SourceError::Unavailable(self.detail.clone()));
            }
            Ok(frame) => {
                if self.last_epoch != Some(frame.device_epoch) {
                    if let Some(old_epoch) = self.last_epoch {
                        tracing::info!(old_epoch, new_epoch = frame.device_epoch, "lamp array device epoch changed");
                    }
                    self.last_epoch = Some(frame.device_epoch);
                }
                let key = SnapshotKey::of(&frame);
                if self.last_snapshot == Some(key) {
                    // A snapshot we have already rendered. Not an error, not new
                    // work: leave the colours alone and say so.
                    self.repeated_snapshot_reads += 1;
                    self.detail = format!("frame {} is unchanged", frame.frame_sequence);
                    if let Some(last) = self.last_new_at {
                        let age = now.saturating_duration_since(last);
                        if age > Duration::from_secs(2) {
                            self.detail = format!(
                                "{} (stale: no new frame for {} ms)",
                                self.detail,
                                age.as_millis()
                            );
                        }
                    }
                    let per_key = if self.last_colours.len() == model.keys.len() {
                        self.last_colours.clone()
                    } else {
                        vec![Rgb8::BLACK; model.keys.len()]
                    };
                    return Ok(SourceOutput {
                        per_key,
                        bands: None,
                        detail: self.detail.clone(),
                    });
                }
                self.last_new_at = Some(now);
                self.last_snapshot = Some(key);
                self.frames += 1;
                let layout = FrameLayout {
                    planes: 2,
                    leds_per_plane: model.keys.len(),
                    key_count: model.keys.len(),
                };
                match driver_ipc::LampArraySource::new(layout) {
                    Ok(mapper) => match mapper.physical_frame(&frame) {
                        Ok(physical) => {
                            let mut per_key = Vec::with_capacity(model.keys.len());
                            let mut bands = Vec::with_capacity(model.keys.len());
                            for key in 0..model.keys.len() {
                                let upper = physical
                                    .get(layout.physical_index(key, 0))
                                    .copied()
                                    .map(Rgb8::from_array)
                                    .unwrap_or(Rgb8::BLACK);
                                let lower = physical
                                    .get(layout.physical_index(key, 1))
                                    .copied()
                                    .map(Rgb8::from_array)
                                    .unwrap_or(Rgb8::BLACK);
                                per_key.push(upper);
                                bands.push((upper, lower));
                            }
                            self.last_colours = per_key.clone();
                            self.detail = format!(
                                "frame {} from the lamp array driver",
                                frame.frame_sequence
                            );
                            return Ok(SourceOutput {
                                per_key,
                                bands: Some(bands),
                                detail: self.detail.clone(),
                            });
                        }
                        Err(error) => {
                            self.errors += 1;
                            self.detail = format!("the driver frame did not map: {error}");
                            return Err(SourceError::Failed(self.detail.clone()));
                        }
                    },
                    Err(error) => {
                        self.errors += 1;
                        self.detail = format!("the LED layout was rejected: {error}");
                        return Err(SourceError::Failed(self.detail.clone()));
                    }
                }
            }
            Err(DriverError::NotFound) => {
                if self.last_colours.len() != model.keys.len() {
                    self.detail = "waiting for the first frame".into();
                    return Err(SourceError::Unavailable(self.detail.clone()));
                }
                // Nothing new is the normal case on a slow light effect: hold the
                // last colours rather than flashing black between frames.
                self.detail = "no new frame; holding the last one".into();
            }
            Err(error) => {
                self.errors += 1;
                self.available = false;
                self.reason = Some(format!("the LampArray driver stopped answering: {error}"));
                self.detail = self.reason.clone().unwrap_or_default();
                return Err(SourceError::Unavailable(self.detail.clone()));
            }
        }

        if let Some(last) = self.last_new_at {
            let age = now.saturating_duration_since(last);
            if age > Duration::from_secs(2) && !self.detail.contains("stale") {
                self.detail = format!("{} (stale: no new frame for {} ms)", self.detail, age.as_millis());
            }
        }
        let per_key = if self.last_colours.len() == model.keys.len() {
            self.last_colours.clone()
        } else {
            vec![Rgb8::BLACK; model.keys.len()]
        };
        Ok(SourceOutput {
            per_key,
            bands: None,
            detail: self.detail.clone(),
        })
    }

    fn status(&self) -> SourceStatus {
        SourceStatus {
            name: "lamp array".into(),
            kind: "lamparray".into(),
            available: self.available,
            simulated: self.mock,
            reason: self.reason.clone(),
            detail: self.detail.clone(),
            sample_ms: 0.0,
            samples: self.samples,
            errors: self.errors,
        }
    }

    fn is_simulated(&self) -> bool {
        self.mock
    }
}

/// The LampArray path end to end: a committed driver frame becomes per-key
/// colours with both LEDs addressed, and an absent driver says so.
#[cfg(test)]
mod lamp_array_tests {
    use super::*;

    fn mapping() -> SpatialMapping {
        SpatialMapping::Uniform {
            region: SampleRegion::FULL,
        }
    }

    #[test]
    fn a_lamp_array_frame_reaches_every_key_and_both_leds() {
        use crate::driver_ipc::{FrameFlags, MockDriverClient};
        use lamparray::TopologyKind;

        let mut client = MockDriverClient::new(TopologyKind::Keyboard63);
        // 63 lamps, each a different colour, so a shifted or duplicated index
        // shows up as a mismatch rather than passing by luck.
        let colors: Vec<[u8; 3]> = (0..63u8)
            .map(|index| [index.wrapping_mul(4), 255 - index, index])
            .collect();
        client
            .server_mut()
            .commit(&colors, FrameFlags::COMPLETE, 0)
            .expect("63 colours is one of the two topologies");

        let mut source = super::LampArrayFrames::new(Box::new(client));
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2)
            .expect("the built-in model parses");
        let output = source
            .sample(&model, &mapping(), DualLedMode::SameColor, Instant::now())
            .expect("a sample never fails while the driver is answering");

        assert_eq!(output.per_key.len(), 63, "one colour per key");
        for (index, colour) in colors.iter().enumerate() {
            assert_eq!(
                output.per_key[index],
                Rgb8::from_array(*colour),
                "key {index} took the wrong lamp's colour"
            );
        }

        let bands = output.bands.expect("the split modes need both LEDs");
        assert_eq!(bands.len(), 63);
        for (index, colour) in colors.iter().enumerate() {
            // A 63-lamp topology gives each key's two LEDs the same colour.
            assert_eq!(bands[index].0, Rgb8::from_array(*colour));
            assert_eq!(bands[index].1, Rgb8::from_array(*colour));
        }
        assert_eq!(source.frames(), 1);
        assert!(source.status().available);
    }

    #[test]
    fn a_repeated_snapshot_frame_is_not_worked_on_twice() {
        use crate::driver_ipc::{FrameFlags, MockDriverClient};
        use lamparray::TopologyKind;

        let mut client = MockDriverClient::new(TopologyKind::Keyboard63);
        let colours = vec![[9u8, 8, 7]; 63];
        client
            .server_mut()
            .commit(&colours, FrameFlags::COMPLETE, 0)
            .expect("63 colours");

        let mut source = LampArrayFrames::new(Box::new(client));
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).expect("model");

        let first = source
            .sample(&model, &mapping(), DualLedMode::SameColor, Instant::now())
            .expect("sample");
        // The mock hands a frame out once, so simulate the snapshot behaviour by
        // committing nothing and asking again: the source must hold, not invent.
        let _ = source.sample(&model, &mapping(), DualLedMode::SameColor, Instant::now());
        assert_eq!(first.per_key[0], Rgb8::from_array([9, 8, 7]));
        assert_eq!(source.frames(), 1, "only one frame was ever produced");
    }

    #[test]
    fn a_missing_driver_reports_itself_unavailable_instead_of_going_black_silently() {
        use crate::driver_ipc::UnavailableDriverClient;

        let mut source = super::LampArrayFrames::new(Box::new(UnavailableDriverClient::new()));
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2)
            .expect("the built-in model parses");
        let err = source
            .sample(&model, &mapping(), DualLedMode::SameColor, Instant::now())
            .expect_err("absent driver must return Err instead of flashing black");
        assert!(matches!(err, SourceError::Unavailable(_)));

        let status = source.status();
        assert!(
            !status.available,
            "an absent driver must not look available"
        );
        assert!(
            status.reason.unwrap_or_default().contains("not installed"),
            "the reason has to say why"
        );
    }
    #[test]
    fn the_mock_lamp_array_source_reports_itself_simulated() {
        let source = LampArrayFrames::mock();
        let status = source.status();
        assert!(status.simulated, "a mock-backed source must not pass for hardware");
        assert!(status.available);
    }

    #[test]
    fn a_driver_backed_lamp_array_source_is_not_simulated() {
        use crate::driver_ipc::UnavailableDriverClient;
        let source = super::LampArrayFrames::new(Box::new(UnavailableDriverClient::new()));
        assert!(!source.status().simulated);
    }

    #[test]
    fn repeated_snapshot_does_not_reset_stale_timestamp() {
        use crate::driver_ipc::{FrameFlags, MockDriverClient};
        use lamparray::TopologyKind;

        let mut client = MockDriverClient::new(TopologyKind::Keyboard63);
        let colours = vec![[12u8, 34, 56]; 63];
        client
            .server_mut()
            .commit(&colours, FrameFlags::COMPLETE, 0)
            .expect("63 colours");

        let mut source = LampArrayFrames::new(Box::new(client));
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).expect("model");
        let t0 = Instant::now();
        source
            .sample(&model, &mapping(), DualLedMode::SameColor, t0)
            .expect("first frame succeeds");
        assert_eq!(source.last_new_at, Some(t0));

        let t1 = t0 + Duration::from_secs(3);
        let output = source
            .sample(&model, &mapping(), DualLedMode::SameColor, t1)
            .expect("static frame still returns held colours");
        assert_eq!(output.per_key[0], Rgb8::from_array([12, 34, 56]));
        assert_eq!(
            source.last_new_at,
            Some(t0),
            "repeated/NotFound snapshot must not overwrite last_new_at"
        );
        assert!(
            source.status().detail.contains("stale"),
            "detail should report stale age after 3s: {}",
            source.status().detail
        );
    }
}






