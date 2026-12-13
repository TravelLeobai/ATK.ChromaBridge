//! Where colours come from.
//!
//! A source answers one question: what colour should each key be right now?
//! It never touches the device and never knows the LED count — that separation
//! is what lets the same Chroma or screen source drive any future board.
//!
//! Every source declares whether it is real or simulated, and the UI shows that
//! verbatim. A simulated screen must never be able to pass itself off as a
//! captured one.

use capture_backend::Sampler;
use device_models::DeviceModel;
use lighting_engine::{DualLedMode, Rgb8, SampleRegion, SpatialMapping};
use serde::{Deserialize, Serialize};
use std::time::Instant;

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
