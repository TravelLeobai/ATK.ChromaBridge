//! The lighting pipeline.
//!
//! ```text
//! source ──▶ normalise ──▶ colour ──▶ spatial map ──▶ dual-LED ──▶ schedule ──▶ device
//! ```
//!
//! Three invariants hold the whole thing together:
//!
//! * **Latest frame wins.** A producer never waits for the sink. It overwrites a
//!   single slot; the sink takes whatever is current. A slow device therefore
//!   loses frames instead of accumulating latency — the queue depth is one by
//!   construction, so there is no unbounded growth to guard against.
//! * **The hot path does not allocate.** Every buffer is sized at construction
//!   from the device model and reused; frames are swapped, not created.
//! * **One scheduler per device.** Nothing here knows about `async`, threads or
//!   dispatchers; the caller drives [`Scheduler::tick`] and the engine reports
//!   whether a frame is due.
//!
//! What is deliberately *not* here: per-LED tasks, `tokio::spawn` per frame,
//! and any assumption that the device can absorb 60 FPS. [`Scheduler`] derives
//! the achievable rate from the sink's declared capability and says so.

use device_models::{DeviceModel, LedTopology};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// colour
// ---------------------------------------------------------------------------

/// 8-bit sRGB, the unit the whole pipeline speaks. Conversion to linear light
/// happens only where a shader or an averaging step needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rgb8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb8 {
    pub const BLACK: Rgb8 = Rgb8 { r: 0, g: 0, b: 0 };
    pub const WHITE: Rgb8 = Rgb8 {
        r: 255,
        g: 255,
        b: 255,
    };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_array(value: [u8; 3]) -> Self {
        Self::new(value[0], value[1], value[2])
    }

    pub const fn to_array(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }

    /// Average in linear light.
    ///
    /// Averaging sRGB bytes directly darkens saturated regions: a half red, half
    /// green patch reads as olive instead of yellow-brown. Screen sampling does
    /// a lot of averaging, so it decodes first.
    pub fn average_linear(pixels: &[Rgb8]) -> Rgb8 {
        if pixels.is_empty() {
            return Rgb8::BLACK;
        }
        let mut r = 0.0f32;
        let mut g = 0.0f32;
        let mut b = 0.0f32;
        for pixel in pixels {
            r += srgb_to_linear(pixel.r);
            g += srgb_to_linear(pixel.g);
            b += srgb_to_linear(pixel.b);
        }
        let n = pixels.len() as f32;
        Rgb8::new(
            linear_to_srgb(r / n),
            linear_to_srgb(g / n),
            linear_to_srgb(b / n),
        )
    }

    /// Rec. 709 luma, used for the "dark boost" gate.
    pub fn luma(self) -> f32 {
        0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32
    }

    pub fn lerp(self, other: Rgb8, t: f32) -> Rgb8 {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Rgb8::new(
            mix(self.r, other.r),
            mix(self.g, other.g),
            mix(self.b, other.b),
        )
    }
}

#[inline]
pub fn srgb_to_linear(value: u8) -> f32 {
    let v = value as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb(value: f32) -> u8 {
    let v = value.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

// ---------------------------------------------------------------------------
// frames
// ---------------------------------------------------------------------------

/// How a device's LEDs are laid out, in the only terms the engine needs.
///
/// The bug this type exists to prevent: `led_count` on the device model is the
/// **total physical LED count** (126), while a frame is `planes * leds_per_plane`.
/// Multiplying the total by the plane count produced 252 colours for a 126-LED
/// board - twice the data, wrong positions, two HID reports where one would do.
///
/// Naming the quantities separately, and refusing to build a layout where
/// `planes * leds_per_plane != physical_led_count`, makes that mistake a type
/// error instead of a silent doubling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameLayout {
    /// Logical layers: 1 for a single-LED board, 2 for upper/lower or left/right.
    pub planes: usize,
    /// LEDs **in one plane**, not the whole board.
    pub leds_per_plane: usize,
    /// How many keys the board has, for the consistency check.
    pub key_count: usize,
}

impl FrameLayout {
    /// Derive the layout from a device model, or explain why it does not add up.
    pub fn for_model(model: &DeviceModel) -> Result<Self, String> {
        let planes = match model.lighting.led_topology {
            LedTopology::Single => 1,
            LedTopology::VerticalDual | LedTopology::HorizontalDual => 2,
        };
        let physical = model.lighting.led_count as usize;
        let keys = model.keys.len();

        if planes == 0 {
            return Err("a device must have at least one plane".into());
        }
        if physical == 0 {
            return Err("the device declares no LEDs".into());
        }
        if physical % planes != 0 {
            return Err(format!(
                "{physical} LEDs cannot be split into {planes} equal planes"
            ));
        }

        let leds_per_plane = physical / planes;
        if keys > 0 && leds_per_plane != keys {
            // Not fatal - a board may carry accent LEDs beyond the keys - but it
            // has to be a deliberate difference, so say so rather than guess.
            // No logger here: lighting-engine stays dependency-free so it can be
            // tested in isolation. The mismatch is carried in the struct.
            let _ = keys;
        }

        Ok(Self {
            planes,
            leds_per_plane,
            key_count: keys,
        })
    }

    /// Total colours in one frame. Always equal to the physical LED count.
    pub fn color_count(&self) -> usize {
        self.planes * self.leds_per_plane
    }

    /// Index of a lamp in the packed frame, plane-major.
    pub fn index(&self, plane: usize, led: usize) -> usize {
        plane * self.leds_per_plane + led
    }

    /// Physical LED index for a key, given an interleaved board where key i owns
    /// LEDs i*planes .. i*planes + planes - 1.
    pub fn physical_index(&self, key: usize, plane: usize) -> usize {
        key * self.planes + plane
    }
}

/// One rendered frame: `planes * led_count` contiguous RGB triples.
///
/// Plane 0 is the upper light position, plane 1 the lower one. A single-LED
/// device has one plane.
#[derive(Debug, Clone)]
pub struct Frame {
    pub seq: u64,
    pub captured_at: Instant,
    planes: usize,
    led_count: usize,
    pixels: Vec<[u8; 3]>,
}

impl Frame {
    pub fn new(planes: usize, led_count: usize) -> Self {
        let planes = planes.max(1);
        Self {
            seq: 0,
            captured_at: Instant::now(),
            planes,
            led_count,
            pixels: vec![[0u8; 3]; planes * led_count],
        }
    }

    /// Build from a validated layout: what the engine should use.
    pub fn for_layout(layout: FrameLayout) -> Self {
        Self::new(layout.planes, layout.leds_per_plane)
    }

    /// Total colours in this frame.
    pub fn color_count(&self) -> usize {
        self.pixels.len()
    }

    pub fn planes(&self) -> usize {
        self.planes
    }

    pub fn led_count(&self) -> usize {
        self.led_count
    }

    pub fn pixels(&self) -> &[[u8; 3]] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [[u8; 3]] {
        &mut self.pixels
    }

    /// One LED on one plane.
    #[inline]
    pub fn get(&self, plane: usize, led: usize) -> Rgb8 {
        let index = plane * self.led_count + led;
        self.pixels
            .get(index)
            .map(|p| Rgb8::from_array(*p))
            .unwrap_or(Rgb8::BLACK)
    }

    #[inline]
    pub fn set(&mut self, plane: usize, led: usize, color: Rgb8) {
        if led < self.led_count && plane < self.planes {
            self.pixels[plane * self.led_count + led] = color.to_array();
        }
    }

    /// Resize in place, keeping capacity where possible. Called only when the
    /// device model changes, never per frame.
    pub fn reshape(&mut self, planes: usize, led_count: usize) {
        self.planes = planes.max(1);
        self.led_count = led_count;
        self.pixels.clear();
        self.pixels.resize(self.planes * self.led_count, [0, 0, 0]);
    }

    pub fn fill(&mut self, color: Rgb8) {
        self.pixels.fill(color.to_array());
    }

    pub fn is_dark(&self) -> bool {
        self.pixels
            .iter()
            .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
    }
}

/// A one-deep hand-off slot.
///
/// The producer overwrites; the consumer takes. Neither blocks the other for
/// longer than a memcpy of a few hundred bytes. This is the "bounded queue" the
/// design asks for, with the bound set to one: the only frame that can ever be
/// dropped is one that was already stale.
#[derive(Clone)]
pub struct LatestSlot {
    inner: Arc<SlotInner>,
}

struct SlotInner {
    frame: Mutex<Frame>,
    version: AtomicU64,
    /// Counts frames a producer replaced before a consumer took them.
    superseded: AtomicU64,
}

impl LatestSlot {
    pub fn new(planes: usize, led_count: usize) -> Self {
        Self {
            inner: Arc::new(SlotInner {
                frame: Mutex::new(Frame::new(planes, led_count)),
                version: AtomicU64::new(0),
                superseded: AtomicU64::new(0),
            }),
        }
    }

    pub fn version(&self) -> u64 {
        self.inner.version.load(Ordering::Acquire)
    }

    pub fn superseded_count(&self) -> u64 {
        self.inner.superseded.load(Ordering::Relaxed)
    }

    /// Publish a frame. The callback mutates the slot's buffer in place, so the
    /// producer never allocates and never hands over ownership.
    pub fn publish(&self, seq: u64, mutate: impl FnOnce(&mut Frame)) {
        let mut guard = self.inner.frame.lock();
        mutate(&mut guard);
        guard.seq = seq;
        guard.captured_at = Instant::now();
        drop(guard);
        self.inner.version.fetch_add(1, Ordering::Release);
    }

    /// Take a copy of the current frame if it is newer than `seen`.
    pub fn take_if_newer(&self, seen: u64, out: &mut Frame) -> Option<u64> {
        let version = self.inner.version.load(Ordering::Acquire);
        if version == seen {
            return None;
        }
        let guard = self.inner.frame.lock();
        out.planes = guard.planes;
        out.led_count = guard.led_count;
        out.seq = guard.seq;
        out.captured_at = guard.captured_at;
        if out.pixels.len() != guard.pixels.len() {
            out.pixels.resize(guard.pixels.len(), [0, 0, 0]);
        }
        out.pixels.copy_from_slice(&guard.pixels);
        drop(guard);
        Some(version)
    }

    pub fn note_superseded(&self) {
        self.inner.superseded.fetch_add(1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// colour processing
// ---------------------------------------------------------------------------

/// User-facing colour controls, all applied in linear light except brightness,
/// which scales after gamma so the slider behaves the way people expect.
fn default_output_gain() -> f32 {
    1.0
}

fn default_lower_gain() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorSettings {
    /// 0.0 to 2.0; 1.0 leaves the source untouched.
    pub brightness: f32,
    /// 0.0 greyscale to 2.0 doubled saturation.
    pub saturation: f32,
    /// 0.4 to 2.6; 1.0 is untouched.
    pub gamma: f32,
    /// Lifts dark frames so a mostly-black screen is not a dead keyboard. 0 disables.
    pub dark_boost: f32,
    /// One-pole temporal filter. 0 = no smoothing, 1 = frozen.
    pub smoothing: f32,
    /// Post-sRGB linear multiplier (0.0 to 6.0; 1.0 untouched) so dim Ambient
    /// Awareness frames can still reach full 255 LED output.
    #[serde(default = "default_output_gain")]
    pub output_gain: f32,
    /// Relative multiplier for the lower LED plane (0.0 to 2.0; 1.0 matches upper).
    #[serde(default = "default_lower_gain")]
    pub lower_gain: f32,
    /// sRGB cutoff threshold (0 to 60; 0 disables). Pixels whose max channel is
    /// at or below this value are forced to pure black `[0, 0, 0]` before any
    /// saturation, dark boost, or output gain runs.
    #[serde(default)]
    pub black_floor: u8,
    /// Low-chroma noise suppression (0 to 20; 0 disables). Pixels whose
    /// `max - min` channel spread is at or below this value are collapsed to
    /// neutral grey before saturation so compression tint is not amplified.
    #[serde(default)]
    pub denoise: u8,
    /// Hard ceiling on any channel after processing, 0 to 255.
    pub max_level: u8,
}

impl Default for ColorSettings {
    fn default() -> Self {
        Self {
            brightness: 1.0,
            saturation: 1.0,
            gamma: 1.0,
            dark_boost: 0.0,
            smoothing: 0.0,
            output_gain: 1.0,
            lower_gain: 1.0,
            black_floor: 0,
            denoise: 0,
            max_level: 255,
        }
    }
}

impl ColorSettings {
    /// Are these settings a no-op? Lets the pipeline skip a whole pass.
    pub fn is_neutral(&self) -> bool {
        (self.brightness - 1.0).abs() < f32::EPSILON
            && (self.saturation - 1.0).abs() < f32::EPSILON
            && (self.gamma - 1.0).abs() < f32::EPSILON
            && self.dark_boost <= 0.0
            && (self.output_gain - 1.0).abs() < f32::EPSILON
            && (self.lower_gain - 1.0).abs() < f32::EPSILON
            && self.black_floor == 0
            && self.denoise == 0
            && self.max_level == 255
    }
}

/// Applies [`ColorSettings`] and the temporal filter.
///
/// The previous frame is kept so smoothing costs one extra buffer, not one
/// allocation per frame.
pub struct ColorProcessor {
    settings: ColorSettings,
    previous: Vec<[f32; 3]>,
}

impl ColorProcessor {
    pub fn new(settings: ColorSettings, pixel_count: usize) -> Self {
        Self {
            settings,
            previous: vec![[0.0; 3]; pixel_count],
        }
    }

    pub fn settings(&self) -> &ColorSettings {
        &self.settings
    }

    pub fn set_settings(&mut self, settings: ColorSettings) {
        self.settings = settings;
    }

    pub fn resize(&mut self, pixel_count: usize) {
        self.previous.clear();
        self.previous.resize(pixel_count, [0.0; 3]);
    }

    /// Process one frame in place.
    pub fn process(&mut self, frame: &mut Frame) {
        let s = self.settings.clone();
        if self.previous.len() != frame.pixels.len() {
            self.resize(frame.pixels.len());
        }

        // Spatial-only path: no previous frame needed, so smoothing cannot lag.
        let smoothing = s.smoothing.clamp(0.0, 0.95);

        let floor = s.black_floor.min(60);
        let denoise = s.denoise.min(20);

        for (index, pixel) in frame.pixels.iter_mut().enumerate() {
            // 0. black floor cutoff + soft linear remap, plus low-chroma denoise
            let mut pr = pixel[0];
            let mut pg = pixel[1];
            let mut pb = pixel[2];
            let hi = pr.max(pg).max(pb);
            let lo = pr.min(pg).min(pb);
            if floor > 0 {
                if hi <= floor {
                    pr = 0;
                    pg = 0;
                    pb = 0;
                } else {
                    let span = (255 - floor) as f32;
                    let remap = |c: u8| -> u8 {
                        ((c.saturating_sub(floor) as f32) * 255.0 / span)
                            .round()
                            .clamp(0.0, 255.0) as u8
                    };
                    pr = remap(pr);
                    pg = remap(pg);
                    pb = remap(pb);
                }
            }
            if denoise > 0 && hi > 0 && hi.saturating_sub(lo) <= denoise {
                let grey = ((pr as u16 + pg as u16 + pb as u16) / 3) as u8;
                pr = grey;
                pg = grey;
                pb = grey;
            }

            // 1. decode to linear light
            let mut r = srgb_to_linear(pr);
            let mut g = srgb_to_linear(pg);
            let mut b = srgb_to_linear(pb);

            // 2. dark boost, in linear light, before saturation so it lifts
            //    chroma along with luma instead of washing colour out
            if s.dark_boost > 0.0 {
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                if luma > 0.001 && luma < 0.5 {
                    let lift = (1.0 - luma / 0.5).powi(2) * s.dark_boost;
                    r += lift * r;
                    g += lift * g;
                    b += lift * b;
                }
            }

            // 3. saturation around luma
            if (s.saturation - 1.0).abs() > f32::EPSILON {
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                r = luma + (r - luma) * s.saturation;
                g = luma + (g - luma) * s.saturation;
                b = luma + (b - luma) * s.saturation;
            }

            // 4. gamma
            if (s.gamma - 1.0).abs() > f32::EPSILON {
                let inverse = 1.0 / s.gamma.max(0.05);
                r = r.max(0.0).powf(inverse);
                g = g.max(0.0).powf(inverse);
                b = b.max(0.0).powf(inverse);
            }

            // 5. brightness
            if (s.brightness - 1.0).abs() > f32::EPSILON {
                r *= s.brightness;
                g *= s.brightness;
                b *= s.brightness;
            }

            // 6. temporal filter
            let previous = &mut self.previous[index];
            if smoothing > 0.0 {
                r = previous[0] * smoothing + r * (1.0 - smoothing);
                g = previous[1] * smoothing + g * (1.0 - smoothing);
                b = previous[2] * smoothing + b * (1.0 - smoothing);
            }
            previous[0] = r;
            previous[1] = g;
            previous[2] = b;

            // 7. back to sRGB, apply post-sRGB output gain, clamped by max_level
            let ceiling = s.max_level as f32 / 255.0;
            let gain = s.output_gain.clamp(0.0, 6.0);
            let scale = |ch: f32| -> u8 {
                let base = clamp_level(linear_to_srgb(ch), s.max_level, ceiling);
                ((base as f32) * gain)
                    .round()
                    .clamp(0.0, s.max_level as f32) as u8
            };
            *pixel = [scale(r), scale(g), scale(b)];
        }
    }

    /// Drop the temporal history, e.g. when the source changes.
    pub fn reset_history(&mut self) {
        self.previous.iter_mut().for_each(|p| *p = [0.0; 3]);
    }
}

#[inline]
fn clamp_level(value: u8, max_level: u8, _ceiling: f32) -> u8 {
    value.min(max_level)
}

// ---------------------------------------------------------------------------
// spatial mapping
// ---------------------------------------------------------------------------

/// A rectangle on the captured surface, normalised to 0..1 so it survives a
/// resolution change.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SampleRegion {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl SampleRegion {
    pub const FULL: SampleRegion = SampleRegion {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            w: w.clamp(0.0, 1.0),
            h: h.clamp(0.0, 1.0),
        }
    }

    pub fn centre(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// Map a point inside this region to 0..1 in region-local space.
    pub fn local(&self, u: f32, v: f32) -> (f32, f32) {
        (self.x + u * self.w, self.y + v * self.h)
    }
}

/// How a key's two light positions relate to the sampled colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DualLedMode {
    /// Both LEDs take the same colour. The safe default.
    SameColor,
    /// Upper reads the top half of the key's sample, lower the bottom half.
    VerticalSplit,
    /// Upper reads the top of the whole screen band, lower the bottom.
    ScreenBands,
    /// Upper is the sampled colour, lower is a darkened version of it.
    Accent,
}

impl DualLedMode {
    pub fn label(self) -> &'static str {
        match self {
            DualLedMode::SameColor => "both LEDs identical",
            DualLedMode::VerticalSplit => "upper/lower split at the key",
            DualLedMode::ScreenBands => "upper/lower follow screen bands",
            DualLedMode::Accent => "lower LED is a dim accent",
        }
    }
}

/// How the screen maps onto the keyboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SpatialMapping {
    /// One region for the whole board.
    Uniform { region: SampleRegion },
    /// Columns follow screen columns, rows follow screen bands.
    Grid {
        region: SampleRegion,
        /// Horizontal margin, 0..0.45, ignored for keys that span the bottom row.
        margin: f32,
    },
    /// Explicit per-key regions, for calibration.
    PerKey { regions: Vec<SampleRegion> },
}

impl SpatialMapping {
    pub fn region_of(
        &self,
        key_index: usize,
        key: &device_models::Key,
        width_u: f32,
    ) -> SampleRegion {
        match self {
            SpatialMapping::Uniform { region } => *region,
            SpatialMapping::Grid { region, margin } => {
                let usable_w = 1.0 - 2.0 * margin;
                let key_centre = key.x + key.w / 2.0;
                let u = (key_centre / width_u.max(0.001)).clamp(0.0, 1.0);
                let x = region.x + (margin + u * usable_w) * region.w;
                // Five bands, one per row, but a wide key (space) gets one band
                // so its two LEDs do not disagree across 6.5 key widths.
                let band = if key.w >= 4.0 {
                    0.5
                } else {
                    (key.y + key.h / 2.0) / 5.0
                };
                let y = region.y + band.clamp(0.0, 1.0) * region.h;
                SampleRegion::new(x - 0.01, y - 0.01, 0.02, 0.02)
            }
            SpatialMapping::PerKey { regions } => regions
                .get(key_index)
                .copied()
                .unwrap_or(SampleRegion::FULL),
        }
    }
}

/// Maps sampled colours onto LEDs.
///
/// The mapper is the only place that knows both the device layout and the
/// screen geometry, which keeps the two independent: change the device JSON and
/// the screen mapping still works.
pub struct Mapper {
    led_count: usize,
    planes: usize,
    modes: Vec<Option<DualLedMode>>,
    default_mode: DualLedMode,
}

impl Mapper {
    pub fn new(model: &DeviceModel) -> Self {
        let planes = match model.lighting.led_topology {
            LedTopology::Single => 1,
            LedTopology::VerticalDual | LedTopology::HorizontalDual => 2,
        };
        Self {
            led_count: model.lighting.led_count as usize,
            planes,
            modes: vec![None; model.keys.len()],
            default_mode: DualLedMode::SameColor,
        }
    }

    pub fn planes(&self) -> usize {
        self.planes
    }

    /// LEDs in one plane, not the whole board.
    pub fn leds_per_plane(&self) -> usize {
        if self.planes == 0 {
            self.led_count
        } else {
            self.led_count / self.planes
        }
    }

    pub fn set_mode(&mut self, key_index: usize, mode: DualLedMode) {
        if let Some(slot) = self.modes.get_mut(key_index) {
            *slot = Some(mode);
        }
    }

    /// Clear a per-key override so the key follows the default again.
    pub fn clear_mode(&mut self, key_index: usize) {
        if let Some(slot) = self.modes.get_mut(key_index) {
            *slot = None;
        }
    }

    pub fn set_default_mode(&mut self, mode: DualLedMode) {
        self.default_mode = mode;
    }

    /// Fill `frame` from per-key sampled colours.
    ///
    /// `sampled[i]` is the colour for `model.keys[i]`; `bands[i]` is an optional
    /// `(top, bottom)` pair used by [`DualLedMode::ScreenBands`].
    pub fn apply(
        &mut self,
        frame: &mut Frame,
        model: &DeviceModel,
        sampled: &[Rgb8],
        bands: Option<&[(Rgb8, Rgb8)]>,
    ) {
        if frame.led_count() != self.led_count || frame.planes() != self.planes {
            frame.reshape(self.planes, self.led_count);
        }

        for (index, key) in model.keys.iter().enumerate() {
            let base = sampled.get(index).copied().unwrap_or(Rgb8::BLACK);
            let mode = self
                .modes
                .get(index)
                .copied()
                .flatten()
                .unwrap_or(self.default_mode);

            let (upper, lower) = match mode {
                DualLedMode::SameColor => (base, base),
                DualLedMode::Accent => (base, base.lerp(Rgb8::BLACK, 0.55)),
                DualLedMode::VerticalSplit => {
                    let (top, bottom) = bands
                        .and_then(|b| b.get(index).copied())
                        .unwrap_or((base, base));
                    (top, bottom)
                }
                DualLedMode::ScreenBands => {
                    let (top, bottom) = bands
                        .and_then(|b| b.get(index).copied())
                        .unwrap_or((base, base));
                    (top, bottom)
                }
            };

            if let Some(led) = key.led_upper {
                frame.set(0, led as usize, upper);
            }
            if let Some(led) = key.led_lower {
                let plane = if self.planes > 1 { 1 } else { 0 };
                frame.set(plane, led as usize, lower);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// scheduling
// ---------------------------------------------------------------------------

/// Target output rate. The device's declared ceiling still wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetFps {
    Fps15,
    Fps30,
    Fps60,
    Fps120,
}

impl TargetFps {
    pub fn hz(self) -> u32 {
        match self {
            TargetFps::Fps15 => 15,
            TargetFps::Fps30 => 30,
            TargetFps::Fps60 => 60,
            TargetFps::Fps120 => 120,
        }
    }

    pub fn all() -> [TargetFps; 4] {
        [
            TargetFps::Fps15,
            TargetFps::Fps30,
            TargetFps::Fps60,
            TargetFps::Fps120,
        ]
    }
}

/// Frame timing and drop accounting for one device.
///
/// The scheduler never promises a rate the sink cannot take. It computes
/// `effective_hz = min(target, declared_ceiling)` and, when the measured write
/// cost says the sink cannot keep up, lowers the effective rate and reports it
/// rather than building a backlog.
#[derive(Debug, Clone)]
pub struct Scheduler {
    target_hz: u32,
    ceiling_hz: u32,
    effective_hz: u32,
    last_tick: Option<Instant>,
    /// Exponentially weighted write cost, in microseconds.
    write_cost_us: f32,
    frames_due: u64,
    frames_written: u64,
    frames_dropped: u64,
    /// Rolling window of measured end-to-end latency, milliseconds.
    latency_window: VecDeque<f32>,
    latency_sorted: Vec<f32>,
}

use std::collections::VecDeque;

const LATENCY_WINDOW: usize = 240;

impl Scheduler {
    pub fn new(target: TargetFps, ceiling_hz: u32) -> Self {
        let target_hz = target.hz();
        let ceiling_hz = ceiling_hz.max(1);
        Self {
            target_hz,
            ceiling_hz,
            effective_hz: target_hz.min(ceiling_hz),
            last_tick: None,
            write_cost_us: 0.0,
            frames_due: 0,
            frames_written: 0,
            frames_dropped: 0,
            latency_window: VecDeque::with_capacity(LATENCY_WINDOW),
            latency_sorted: Vec::with_capacity(LATENCY_WINDOW),
        }
    }

    pub fn target_hz(&self) -> u32 {
        self.target_hz
    }

    pub fn effective_hz(&self) -> u32 {
        self.effective_hz
    }

    pub fn ceiling_hz(&self) -> u32 {
        self.ceiling_hz
    }

    pub fn set_target(&mut self, target: TargetFps) {
        self.target_hz = target.hz();
        self.effective_hz = self.adaptive_hz();
    }

    pub fn set_ceiling(&mut self, ceiling_hz: u32) {
        self.ceiling_hz = ceiling_hz.max(1);
        self.effective_hz = self.adaptive_hz();
    }

    pub fn interval(&self) -> Duration {
        Duration::from_micros(1_000_000 / self.effective_hz.max(1) as u64)
    }

    /// Is a frame due now?
    pub fn is_due(&mut self, now: Instant) -> bool {
        match self.last_tick {
            None => {
                self.last_tick = Some(now);
                self.frames_due += 1;
                true
            }
            Some(last) => {
                let elapsed = now.saturating_duration_since(last);
                if elapsed >= self.interval() {
                    // Snap `last_tick` forward by whole intervals so a stalled
                    // scheduler does not build a burst of catch-up frames.
                    let intervals =
                        (elapsed.as_micros() / self.interval().as_micros().max(1)) as u32;
                    self.last_tick = Some(last + self.interval() * intervals.max(1));
                    self.frames_due += 1;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Record a completed write. Feeds both the latency P95 and the adaptive rate.
    pub fn record_write(&mut self, latency: Duration) {
        self.frames_written += 1;
        let us = latency.as_secs_f32() * 1e6;
        self.write_cost_us = if self.write_cost_us == 0.0 {
            us
        } else {
            self.write_cost_us * 0.9 + us * 0.1
        };

        if self.latency_window.len() == LATENCY_WINDOW {
            self.latency_window.pop_front();
        }
        self.latency_window.push_back(latency.as_secs_f32() * 1e3);

        if self.frames_written.is_multiple_of(30) {
            self.effective_hz = self.adaptive_hz();
        }
    }

    /// A frame that arrived too late to be worth sending.
    pub fn record_drop(&mut self) {
        self.frames_dropped += 1;
    }

    /// 95th percentile of the recent latency window, in milliseconds.
    pub fn latency_p95_ms(&mut self) -> Option<f32> {
        if self.latency_window.is_empty() {
            return None;
        }
        self.latency_sorted.clear();
        self.latency_sorted
            .extend(self.latency_window.iter().copied());
        self.latency_sorted
            .sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let index = ((self.latency_sorted.len() as f32) * 0.95).ceil() as usize;
        self.latency_sorted
            .get(index.saturating_sub(1).min(self.latency_sorted.len() - 1))
            .copied()
    }

    fn adaptive_hz(&self) -> u32 {
        let ceiling = self.target_hz.min(self.ceiling_hz).max(1);
        if self.write_cost_us <= 0.0 {
            return ceiling;
        }
        // If one write costs more than one interval, we cannot hold the target.
        let affordable = (1_000_000.0 / (self.write_cost_us * 1.15)) as u32;
        affordable.clamp(1, ceiling)
    }

    pub fn stats(&self) -> SchedulerStats {
        SchedulerStats {
            target_hz: self.target_hz,
            effective_hz: self.effective_hz,
            frames_due: self.frames_due,
            frames_written: self.frames_written,
            frames_dropped: self.frames_dropped,
            write_cost_us: self.write_cost_us,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchedulerStats {
    pub target_hz: u32,
    pub effective_hz: u32,
    pub frames_due: u64,
    pub frames_written: u64,
    pub frames_dropped: u64,
    pub write_cost_us: f32,
}

// ---------------------------------------------------------------------------
// diff encoding
// ---------------------------------------------------------------------------

/// Which LEDs differ from the last frame that reached the device.
///
/// The split between [`DiffEncoder::diff`] and [`DiffEncoder::commit`] is the
/// whole point: a diff is only history once the device accepted it. A write that
/// times out stays dirty and is retried by the next frame instead of being lost.
#[derive(Debug, Clone, Default)]
pub struct DiffEncoder {
    previous: Vec<[u8; 3]>,
    dirty: Vec<u16>,
    /// Nothing is known about the device until it acknowledges something, so
    /// the first frame is always sent in full. A black-first-frame shortcut
    /// would silently leave a board showing its own effect.
    acknowledged: bool,
}

impl DiffEncoder {
    /// The last colours this encoder knows the device has accepted.
    pub fn previous(&self) -> &[[u8; 3]] {
        &self.previous
    }

    pub fn new(pixel_count: usize) -> Self {
        Self {
            previous: vec![[0u8; 3]; pixel_count],
            dirty: Vec::with_capacity(pixel_count),
            acknowledged: false,
        }
    }

    pub fn resize(&mut self, pixel_count: usize) {
        self.previous.clear();
        self.previous.resize(pixel_count, [0, 0, 0]);
        self.dirty.clear();
        self.acknowledged = false;
    }

    /// LED indices whose colour differs from what the device last acknowledged.
    ///
    /// Plane-major, so index = plane * led_count + led.
    pub fn diff(&mut self, frame: &Frame) -> &[u16] {
        self.dirty.clear();
        if self.previous.len() != frame.pixels.len() {
            self.resize(frame.pixels.len());
        }
        if !self.acknowledged {
            self.dirty.extend(0..(frame.pixels.len() as u16));
            return &self.dirty;
        }
        for (index, pixel) in frame.pixels.iter().enumerate() {
            if *pixel != self.previous[index] {
                self.dirty.push(index as u16);
            }
        }
        &self.dirty
    }

    /// Record that these LEDs were accepted by the device.
    pub fn commit(&mut self, frame: &Frame, accepted: &[u16]) {
        if !accepted.is_empty() {
            self.acknowledged = true;
        }
        for index in accepted {
            if let Some(pixel) = frame.pixels.get(*index as usize) {
                if let Some(slot) = self.previous.get_mut(*index as usize) {
                    *slot = *pixel;
                }
            }
        }
    }

    /// Everything is dirty again, e.g. after a reconnect.
    pub fn invalidate(&mut self) {
        self.acknowledged = false;
    }

    /// How many LEDs match the last acknowledged frame. Diagnostics only.
    pub fn clean_count(&self, frame: &Frame) -> usize {
        frame
            .pixels
            .iter()
            .zip(self.previous.iter())
            .filter(|(a, b)| a == b)
            .count()
    }
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use device_models::{DeviceModel, BUILTIN_FUZZY63_V2};

    #[test]
    fn linear_average_beats_byte_average() {
        let red = Rgb8::new(255, 0, 0);
        let green = Rgb8::new(0, 255, 0);
        let linear = Rgb8::average_linear(&[red, green]);
        let naive = Rgb8::new(127, 127, 0);
        // Linear-light averaging keeps more red and green than the byte average.
        assert!(linear.r > naive.r, "{linear:?} vs {naive:?}");
        assert!(linear.g > naive.g, "{linear:?} vs {naive:?}");
        assert_eq!(linear.b, 0);
    }

    #[test]
    fn srgb_round_trip_is_stable() {
        for value in [0u8, 1, 16, 64, 128, 200, 254, 255] {
            let back = linear_to_srgb(srgb_to_linear(value));
            assert!(
                (back as i32 - value as i32).abs() <= 1,
                "{value} round-tripped to {back}"
            );
        }
    }

    #[test]
    fn neutral_settings_are_detected() {
        assert!(ColorSettings::default().is_neutral());
        let settings = ColorSettings {
            gamma: 1.2,
            ..ColorSettings::default()
        };
        assert!(!settings.is_neutral());
    }

    #[test]
    fn brightness_scales_and_max_level_clamps() {
        let mut frame = Frame::new(1, 2);
        frame.set(0, 0, Rgb8::new(200, 100, 50));
        frame.set(0, 1, Rgb8::WHITE);
        let mut processor = ColorProcessor::new(
            ColorSettings {
                brightness: 0.5,
                max_level: 120,
                ..Default::default()
            },
            2,
        );
        processor.process(&mut frame);
        // Half the linear light is *not* half the sRGB byte: the transfer curve
        // puts 0.2888 linear at roughly 146. The useful assertion is that it
        // darkened substantially and that the ceiling still applies.
        let scaled = frame.get(0, 0);
        assert!(scaled.r < 200, "brightness 0.5 must darken, got {scaled:?}");
        assert!(
            scaled.r > 100,
            "brightness 0.5 must not crush, got {scaled:?}"
        );
        assert_eq!(frame.get(0, 1).r, 120, "max_level must clamp");
        assert!(frame.get(0, 1).g <= 120 && frame.get(0, 1).b <= 120);
    }

    #[test]
    fn smoothing_converges_toward_the_target() {
        let settings = ColorSettings {
            smoothing: 0.5,
            ..Default::default()
        };
        let mut processor = ColorProcessor::new(settings, 1);
        let mut frame = Frame::new(1, 1);
        frame.set(0, 0, Rgb8::WHITE);
        let mut readings = vec![];
        for _ in 0..8 {
            processor.process(&mut frame);
            readings.push(frame.get(0, 0).r);
            frame.set(0, 0, Rgb8::WHITE);
        }
        assert!(readings.windows(2).all(|w| w[1] >= w[0]), "{readings:?}");
        assert!(*readings.last().unwrap() > 200, "{readings:?}");
    }

    #[test]
    fn latest_slot_reports_only_newer_frames() {
        let slot = LatestSlot::new(1, 4);
        let mut out = Frame::new(1, 4);
        assert!(slot.take_if_newer(0, &mut out).is_none());

        slot.publish(1, |frame| frame.set(0, 0, Rgb8::WHITE));
        let version = slot.take_if_newer(0, &mut out).unwrap();
        assert_eq!(out.get(0, 0), Rgb8::WHITE);
        assert!(slot.take_if_newer(version, &mut out).is_none());

        slot.publish(2, |frame| frame.set(0, 1, Rgb8::new(9, 9, 9)));
        assert!(slot.take_if_newer(version, &mut out).is_some());
        assert_eq!(out.get(0, 1), Rgb8::new(9, 9, 9));
    }

    #[test]
    fn diff_encoder_emits_everything_then_only_changes() {
        let mut frame = Frame::new(2, 3);
        let mut encoder = DiffEncoder::new(6);

        let first = encoder.diff(&frame).to_vec();
        assert_eq!(first.len(), 6);
        encoder.commit(&frame, &first);
        assert!(encoder.diff(&frame).is_empty());

        frame.set(1, 2, Rgb8::WHITE);
        let third = encoder.diff(&frame).to_vec();
        // plane 1, led 2, led_count 3 -> index 5
        assert_eq!(third, vec![5]);
    }

    #[test]
    fn a_rejected_write_stays_dirty_until_it_is_committed() {
        let mut frame = Frame::new(1, 2);
        frame.set(0, 0, Rgb8::new(10, 20, 30));
        let mut encoder = DiffEncoder::new(2);

        // Nothing has been acknowledged, so the whole board is dirty. The
        // device accepts only LED 1.
        let dirty = encoder.diff(&frame).to_vec();
        assert_eq!(dirty, vec![0, 1]);
        encoder.commit(&frame, &[1]);

        // LED 0 must still be pending, and the board now counts as acknowledged
        // so the diff is a real diff rather than another full frame.
        assert_eq!(encoder.diff(&frame).to_vec(), vec![0]);
        encoder.commit(&frame, &[0]);
        assert!(encoder.diff(&frame).is_empty());
    }

    #[test]
    fn mapper_fills_every_led_of_the_model() {
        let model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        let mut mapper = Mapper::new(&model);
        let mut frame = Frame::new(mapper.planes(), model.lighting.led_count as usize);
        let sampled = vec![Rgb8::new(10, 20, 30); model.keys.len()];
        mapper.apply(&mut frame, &model, &sampled, None);

        for key in &model.keys {
            assert_eq!(
                frame.get(0, key.led_upper.unwrap() as usize),
                Rgb8::new(10, 20, 30),
                "upper LED of {} is unset",
                key.code
            );
            assert_eq!(
                frame.get(1, key.led_lower.unwrap() as usize),
                Rgb8::new(10, 20, 30),
                "lower LED of {} is unset",
                key.code
            );
        }
    }

    #[test]
    fn accent_mode_dims_the_lower_led() {
        let model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        let mut mapper = Mapper::new(&model);
        mapper.set_default_mode(DualLedMode::Accent);
        let mut frame = Frame::new(2, model.lighting.led_count as usize);
        let sampled = vec![Rgb8::WHITE; model.keys.len()];
        mapper.apply(&mut frame, &model, &sampled, None);

        let key = &model.keys[0];
        let upper = frame.get(0, key.led_upper.unwrap() as usize);
        let lower = frame.get(1, key.led_lower.unwrap() as usize);
        assert!(lower.luma() < upper.luma());
    }

    #[test]
    fn grid_mapping_keeps_regions_inside_the_frame() {
        let mapping = SpatialMapping::Grid {
            region: SampleRegion::new(0.1, 0.1, 0.8, 0.8),
            margin: 0.05,
        };
        let model = DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap();
        for key in &model.keys {
            let region = mapping.region_of(0, key, model.identity.width_u);
            assert!(
                region.x >= 0.0 && region.x + region.w <= 1.0001,
                "{region:?}"
            );
            assert!(
                region.y >= 0.0 && region.y + region.h <= 1.0001,
                "{region:?}"
            );
        }
    }

    #[test]
    fn scheduler_never_exceeds_the_device_ceiling() {
        let scheduler = Scheduler::new(TargetFps::Fps60, 8);
        assert_eq!(scheduler.effective_hz(), 8);
    }

    #[test]
    fn scheduler_lowers_the_rate_when_writes_are_slow() {
        let mut scheduler = Scheduler::new(TargetFps::Fps60, 60);
        for _ in 0..60 {
            scheduler.record_write(Duration::from_millis(40));
        }
        assert!(
            scheduler.effective_hz() < 60,
            "effective {} Hz with a 40 ms write",
            scheduler.effective_hz()
        );
        assert!(scheduler.effective_hz() >= 1);
    }

    #[test]
    fn scheduler_p95_is_monotonic_in_the_sample() {
        let mut scheduler = Scheduler::new(TargetFps::Fps60, 60);
        for i in 1..=100 {
            scheduler.record_write(Duration::from_micros(i * 10));
        }
        let p95 = scheduler.latency_p95_ms().unwrap();
        assert!((0.9..=1.0).contains(&p95), "p95 was {p95} ms");
    }

    #[test]
    fn scheduler_does_not_burst_after_a_stall() {
        let mut scheduler = Scheduler::new(TargetFps::Fps60, 60);
        let start = Instant::now();
        assert!(scheduler.is_due(start));
        // Simulate a 500 ms stall: exactly one frame should be due, not 30.
        let later = start + Duration::from_millis(500);
        assert!(scheduler.is_due(later));
        assert!(!scheduler.is_due(later + Duration::from_micros(100)));
        assert_eq!(scheduler.stats().frames_due, 2);
    }

    #[test]
    fn black_floor_and_denoise_kill_dark_compression_noise() {
        let settings = ColorSettings {
            brightness: 1.0,
            saturation: 4.0,
            gamma: 1.0,
            dark_boost: 1.5,
            smoothing: 0.0,
            output_gain: 6.0,
            lower_gain: 1.0,
            black_floor: 20,
            denoise: 6,
            max_level: 255,
        };
        let mut proc = ColorProcessor::new(settings, 2);
        let mut frame = Frame::new(1, 2);
        // Pixel 0: video black noise <= 20 -> must stay completely black [0, 0, 0].
        frame.set(0, 0, Rgb8::from_array([12, 16, 20]));
        // Pixel 1: dark grey with slight cyan tint (spread 5 <= 6) -> neutral grey.
        frame.set(0, 1, Rgb8::from_array([40, 42, 45]));
        proc.process(&mut frame);

        assert_eq!(frame.get(0, 0), Rgb8::BLACK, "black floor must crush noise");
        let p1 = frame.get(0, 1);
        assert_eq!(p1.r, p1.g, "denoise must remove tint before saturation");
        assert_eq!(p1.g, p1.b, "denoise must remove tint before saturation");
    }
}

