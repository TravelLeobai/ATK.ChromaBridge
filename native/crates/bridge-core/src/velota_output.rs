//! Verified Velota temporary RGB output helpers and bounded hardware test state.
//!
//! Reuses `atk_protocol::velota::velota_reports_planes` so the official host
//! emits the exact 2-packet (125 + 15 wire slots, 384 bytes per report) layout
//! verified against the physical ATK FUZZY63 V2 keyboard.

use atk_protocol as proto;
use device_models::DeviceModel;
use lighting_engine::{Frame, FrameLayout};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Logical key count on ATK FUZZY63 V2.
pub const VELOTA_KEY_COUNT: usize = 63;

/// Maximum duration allowed for a user-triggered bounded hardware test.
pub const MAX_BOUNDED_TEST_MS: u64 = 5_000;
/// Minimum duration allowed for a user-triggered bounded hardware test.
pub const MIN_BOUNDED_TEST_MS: u64 = 100;
/// Refresh interval while holding a static/test colour so the keyboard's ~1.8s
/// temporary RGB firmware timeout does not expire mid-frame.
pub const VELOTA_REFRESH_INTERVAL: Duration = Duration::from_millis(65);

/// Which pattern a bounded hardware write test outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoundedTestMode {
    /// Light only Esc (key 0) while leaving all other keys off.
    Esc,
    /// Light all 63 keys with a high-contrast pattern across upper and lower planes.
    Contrast,
}

impl BoundedTestMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Esc => "esc",
            Self::Contrast => "contrast",
        }
    }
}

/// Snapshot of the bounded test state exposed in [`crate::engine::BridgeStatus`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedTestStatus {
    pub active: bool,
    pub mode: Option<BoundedTestMode>,
    pub remaining_ms: u64,
    pub ended_reason: Option<String>,
}

/// Internal state machine for a user-triggered bounded write test.
#[derive(Debug, Clone, Default)]
pub struct BoundedTestState {
    active: bool,
    mode: Option<BoundedTestMode>,
    deadline: Option<Instant>,
    last_write_at: Option<Instant>,
    ended_reason: Option<String>,
}

impl BoundedTestState {
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn mode(&self) -> Option<BoundedTestMode> {
        self.mode
    }

    pub fn start(&mut self, mode: BoundedTestMode, duration_ms: u64, now: Instant) {
        let clamped = duration_ms.clamp(MIN_BOUNDED_TEST_MS, MAX_BOUNDED_TEST_MS);
        self.active = true;
        self.mode = Some(mode);
        self.deadline = Some(now + Duration::from_millis(clamped));
        self.last_write_at = None;
        self.ended_reason = None;
    }

    pub fn stop(&mut self, reason: impl Into<String>) {
        if self.active {
            self.active = false;
            self.deadline = None;
            self.last_write_at = None;
            self.ended_reason = Some(reason.into());
        }
    }

    pub fn invalidate_on_disconnect(&mut self) {
        if self.active {
            self.active = false;
            self.deadline = None;
            self.last_write_at = None;
            self.ended_reason =
                Some("device disconnected; bounded test stopped (no auto-resume)".into());
        }
    }

    /// Returns `true` if the test is still active at `now`; stops and returns
    /// `false` if the independent deadline has expired.
    pub fn check_deadline(&mut self, now: Instant) -> bool {
        if !self.active {
            return false;
        }
        if let Some(deadline) = self.deadline {
            if now >= deadline {
                self.stop("bounded test timed out");
                return false;
            }
        }
        true
    }

    pub fn should_write(&self, now: Instant) -> bool {
        if !self.active {
            return false;
        }
        match self.last_write_at {
            None => true,
            Some(last) => now.saturating_duration_since(last) >= VELOTA_REFRESH_INTERVAL,
        }
    }

    pub fn mark_written(&mut self, now: Instant) {
        self.last_write_at = Some(now);
    }

    pub fn status(&self, now: Instant) -> BoundedTestStatus {
        let remaining_ms = if self.active {
            self.deadline
                .map(|d| d.saturating_duration_since(now).as_millis() as u64)
                .unwrap_or(0)
        } else {
            0
        };
        BoundedTestStatus {
            active: self.active,
            mode: self.mode,
            remaining_ms,
            ended_reason: self.ended_reason.clone(),
        }
    }
}

/// Returns whether Caps Lock is currently toggled on.
#[cfg(windows)]
pub fn caps_lock_active() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetKeyState(n_virt_key: i32) -> i16;
    }
    const VK_CAPITAL: i32 = 0x14;
    // SAFETY: GetKeyState is a standard user32 query with no pointer arguments.
    unsafe { (GetKeyState(VK_CAPITAL) & 1) != 0 }
}

#[cfg(not(windows))]
pub fn caps_lock_active() -> bool {
    false
}

/// Build `(upper, lower)` plane colours for the bounded test pattern.
pub fn bounded_test_planes(
    mode: BoundedTestMode,
    key_count: usize,
) -> (Vec<[u8; 3]>, Vec<[u8; 3]>) {
    let mut upper = vec![[0u8; 3]; key_count];
    let mut lower = vec![[0u8; 3]; key_count];
    match mode {
        BoundedTestMode::Esc => {
            if let Some(esc) = upper.first_mut() {
                *esc = [0, 255, 160];
            }
            if let Some(esc_low) = lower.first_mut() {
                *esc_low = [0, 180, 120];
            }
        }
        BoundedTestMode::Contrast => {
            for idx in 0..key_count {
                upper[idx] = if idx % 2 == 0 {
                    [0, 180, 255]
                } else {
                    [255, 96, 0]
                };
                lower[idx] = [32, 160, 255];
            }
        }
    }
    (upper, lower)
}

/// Encode a plane-major frame buffer into the two 384-byte Velota temporary RGB
/// reports using `atk_protocol::velota::velota_reports_planes`.
pub fn encode_velota_frame(
    pixels: &[[u8; 3]],
    layout: FrameLayout,
    caps_lock: bool,
) -> Result<[Vec<u8>; 2], String> {
    if layout.key_count != VELOTA_KEY_COUNT || layout.leds_per_plane != VELOTA_KEY_COUNT {
        return Err(format!(
            "Velota temporary RGB requires 63 keys, got {} keys / {} per plane",
            layout.key_count, layout.leds_per_plane
        ));
    }
    let expected = layout.planes.max(1) * layout.leds_per_plane;
    if pixels.len() < expected {
        return Err(format!(
            "frame holds {} pixels, expected at least {}",
            pixels.len(),
            expected
        ));
    }
    let upper = &pixels[..VELOTA_KEY_COUNT];
    let lower = if layout.planes >= 2 {
        &pixels[VELOTA_KEY_COUNT..VELOTA_KEY_COUNT * 2]
    } else {
        upper
    };
    proto::velota::velota_reports_planes(upper, lower, caps_lock).map_err(|e| e.to_string())
}

/// Encode a `Mapper`-populated `Frame` into the two 384-byte Velota temporary RGB
/// reports by reading each key's actual `led_upper` (plane 0) and `led_lower`
/// (plane 1) indices from `model`.
pub fn encode_velota_frame_for_model(
    frame: &Frame,
    model: &DeviceModel,
    caps_lock: bool,
    lower_gain: f32,
) -> Result<[Vec<u8>; 2], String> {
    if model.keys.len() != VELOTA_KEY_COUNT {
        return Err(format!(
            "Velota temporary RGB requires 63 keys, got {}",
            model.keys.len()
        ));
    }
    let gain = lower_gain.clamp(0.0, 2.0);
    let scale_lower = |rgb: [u8; 3]| -> [u8; 3] {
        if (gain - 1.0).abs() < f32::EPSILON {
            rgb
        } else {
            [
                (rgb[0] as f32 * gain).round().clamp(0.0, 255.0) as u8,
                (rgb[1] as f32 * gain).round().clamp(0.0, 255.0) as u8,
                (rgb[2] as f32 * gain).round().clamp(0.0, 255.0) as u8,
            ]
        }
    };
    let lower_plane = if frame.planes() > 1 { 1 } else { 0 };
    let stride = frame.led_count();
    let pixels = frame.pixels();
    let mut upper = Vec::with_capacity(VELOTA_KEY_COUNT);
    let mut lower = Vec::with_capacity(VELOTA_KEY_COUNT);
    for key in &model.keys {
        let up = key
            .led_upper
            .and_then(|led| pixels.get(led as usize).copied())
            .unwrap_or([0, 0, 0]);
        let low = key
            .led_lower
            .and_then(|led| pixels.get(lower_plane * stride + led as usize).copied())
            .unwrap_or(up);
        upper.push(up);
        lower.push(scale_lower(low));
    }
    proto::velota::velota_reports_planes(&upper, &lower, caps_lock).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn velota_encoder_builds_two_valid_384_byte_reports_with_caps_lock() {
        let layout = FrameLayout {
            planes: 2,
            leds_per_plane: 63,
            key_count: 63,
        };
        let mut pixels = vec![[10u8, 20, 30]; 126];
        // Distinct colour on key 28 (Caps Lock) upper & lower planes.
        pixels[28] = [1, 2, 3];
        pixels[63 + 28] = [4, 5, 6];

        let no_caps = encode_velota_frame(&pixels, layout, false).expect("valid layout");
        let with_caps = encode_velota_frame(&pixels, layout, true).expect("valid layout");

        for report in no_caps.iter().chain(with_caps.iter()) {
            assert_eq!(report.len(), 384);
            assert!(proto::velota::valid_stream_report(report));
        }

        // Row 0 (14 keys = 28 slots) + Row 1 (14 keys = 28 slots) = 56 slots before Row 2.
        // Header is 5 bytes, 3 bytes per slot.
        let caps_slot_offset = 5 + 56 * 3;
        assert_eq!(&no_caps[0][caps_slot_offset..caps_slot_offset + 3], &[1, 2, 3]);
        assert_eq!(
            &with_caps[0][caps_slot_offset..caps_slot_offset + 3],
            &[255, 0, 0],
            "Caps Lock active must force key 28 red"
        );
    }

    #[test]
    fn model_encoder_lights_all_63_upper_and_all_63_lower_leds_from_mapper() {
        use lighting_engine::{DualLedMode, Mapper, Rgb8};

        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).expect("model");
        let mut mapper = Mapper::new(&model);
        mapper.set_default_mode(DualLedMode::VerticalSplit);
        let mut frame = Frame::new(mapper.planes(), model.lighting.led_count as usize);

        let sampled: Vec<Rgb8> = (0..63u8).map(|i| Rgb8::from_array([i + 1, 100, 200])).collect();
        let bands: Vec<(Rgb8, Rgb8)> = (0..63u8)
            .map(|i| {
                (
                    Rgb8::from_array([i + 1, 10, 20]),
                    Rgb8::from_array([30, 40, i + 100]),
                )
            })
            .collect();
        mapper.apply(&mut frame, &model, &sampled, Some(&bands));

        let reports = encode_velota_frame_for_model(&frame, &model, false, 1.0).expect("encode");
        assert!(proto::velota::valid_stream_report(&reports[0]));
        assert!(proto::velota::valid_stream_report(&reports[1]));

        // Row 0 has 14 upper keys followed by 14 lower keys.
        // Key 13 upper is slot 13, key 0 lower is slot 14, key 13 lower is slot 27.
        let slot = |s: usize| &reports[0][5 + s * 3..5 + s * 3 + 3];
        assert_eq!(slot(0), &[1, 10, 20], "key 0 upper");
        assert_eq!(slot(13), &[14, 10, 20], "key 13 upper");
        assert_eq!(slot(14), &[30, 40, 100], "key 0 lower");
        assert_eq!(slot(27), &[30, 40, 113], "key 13 lower");

        let dimmed = encode_velota_frame_for_model(&frame, &model, false, 0.5).expect("dim");
        let dslot = |s: usize| &dimmed[0][5 + s * 3..5 + s * 3 + 3];
        assert_eq!(dslot(0), &[1, 10, 20], "lower_gain must not change upper");
        assert_eq!(dslot(14), &[15, 20, 50], "lower_gain 0.5 halves lower LEDs");
    }

    #[test]
    fn bounded_test_clamps_duration_expires_and_never_auto_resumes_on_disconnect() {
        let t0 = Instant::now();
        let mut state = BoundedTestState::default();
        state.start(BoundedTestMode::Esc, 60_000, t0);
        assert!(state.is_active());
        assert_eq!(state.status(t0).remaining_ms, 5_000);

        assert!(state.check_deadline(t0 + Duration::from_millis(4_999)));
        assert!(!state.check_deadline(t0 + Duration::from_millis(5_000)));
        assert!(!state.is_active());
        assert_eq!(
            state.status(t0 + Duration::from_millis(5_000)).ended_reason.as_deref(),
            Some("bounded test timed out")
        );

        state.start(BoundedTestMode::Contrast, 2_000, t0);
        state.invalidate_on_disconnect();
        assert!(!state.is_active());
        assert!(state
            .status(t0)
            .ended_reason
            .unwrap_or_default()
            .contains("disconnected"));
    }
}
