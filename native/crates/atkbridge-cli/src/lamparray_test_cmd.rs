//! M3 Standard LampArray Test Controller.
//!
//! Exercises the Windows `LampArray` (HID usage page 0x59) write path against
//! the project's virtual LampArray device ONLY:
//!
//! * `test-pattern`     — deterministic per-lamp RGB pattern via `SetColorsForIndices`
//! * `test-gradient`    — smooth RGB rainbow gradient across all lamps
//! * `test-animation`   — short multi-frame animation at ~30–60 fps
//! * `verify-roundtrip` — write a known pattern via `LampArray` (or `MockDriverClient`
//!   with `--mock`) and verify the received `DriverFrame` colors match
//!
//! # Safety invariant
//!
//! Every write path MUST pass [`verify_virtual_device_summary`] (and re-verify
//! `LampCount` + `LampArrayKind::Keyboard` on the opened `LampArray` object)
//! before touching any lamp. Hardware devices such as Razer keyboards are never
//! opened for writing or modified.

use std::time::{Duration, Instant};

use bridge_core::driver_ipc::{
    DriverClient, DriverError, DriverFrame, FrameFlags, MockDriverClient,
};
use bridge_core::windows_transport::WindowsDriverClient;
use lamparray::TopologyKind;
use windows::Devices::Lights::{LampArray, LampArrayKind};
use windows::UI::Color;

use crate::lamparray_cmd::{
    enumerate_devices, fetch_device, DeviceSummary, KIND_KEYBOARD, PROJECT_VIRTUAL_CONTAINER,
    PROJECT_VIRTUAL_HARDWARE_HINT,
};

const DEFAULT_ANIMATION_FPS: u32 = 30;
const MIN_ANIMATION_FPS: u32 = 1;
const MAX_ANIMATION_FPS: u32 = 60;
const DEFAULT_ANIMATION_FRAMES: usize = 30;
const MAX_ANIMATION_FRAMES: usize = 600;
const ROUNDTRIP_POLL_TIMEOUT: Duration = Duration::from_millis(500);
const ROUNDTRIP_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Options forwarded from CLI flags for the M3 test subcommands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestOptions {
    pub mock: bool,
    pub json: bool,
    pub frames: Option<usize>,
    pub fps: Option<u32>,
    pub topology: Option<TopologyKind>,
}

impl Default for TestOptions {
    fn default() -> Self {
        Self {
            mock: false,
            json: false,
            frames: None,
            fps: None,
            topology: None,
        }
    }
}

/// Dispatch an M3 LampArray test subcommand.
pub fn run_subcommand(
    command: &str,
    args: &[String],
    base_options: TestOptions,
) -> Result<(), String> {
    let options = parse_test_args(args, base_options)?;
    match command {
        "test-pattern" => command_test_pattern(options),
        "test-gradient" => command_test_gradient(options),
        "test-animation" => command_test_animation(options),
        "verify-roundtrip" => command_verify_roundtrip(options),
        other => Err(format!("unknown lamparray test subcommand `{other}`")),
    }
}

fn parse_test_args(args: &[String], mut opts: TestOptions) -> Result<TestOptions, String> {
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--mock" => opts.mock = true,
            "--json" => opts.json = true,
            "--fps" => {
                index += 1;
                let raw = args
                    .get(index)
                    .ok_or_else(|| "`--fps` requires a value".to_string())?;
                let parsed = raw
                    .parse::<u32>()
                    .map_err(|_| format!("invalid `--fps` value `{raw}`"))?;
                if !(MIN_ANIMATION_FPS..=MAX_ANIMATION_FPS).contains(&parsed) {
                    return Err(format!(
                        "`--fps` must be between {MIN_ANIMATION_FPS} and {MAX_ANIMATION_FPS}"
                    ));
                }
                opts.fps = Some(parsed);
            }
            "--frames" => {
                index += 1;
                let raw = args
                    .get(index)
                    .ok_or_else(|| "`--frames` requires a value".to_string())?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid `--frames` value `{raw}`"))?;
                if parsed == 0 || parsed > MAX_ANIMATION_FRAMES {
                    return Err(format!(
                        "`--frames` must be between 1 and {MAX_ANIMATION_FRAMES}"
                    ));
                }
                opts.frames = Some(parsed);
            }
            "--topology" => {
                index += 1;
                let raw = args
                    .get(index)
                    .ok_or_else(|| "`--topology` requires 63 or 126".to_string())?;
                opts.topology = Some(parse_topology_arg(raw)?);
            }
            other => {
                return Err(format!("unknown option `{other}` for lamparray test"));
            }
        }
        index += 1;
    }
    Ok(opts)
}

fn parse_topology_arg(raw: &str) -> Result<TopologyKind, String> {
    match raw.trim() {
        "63" | "keyboard63" => Ok(TopologyKind::Keyboard63),
        "126" | "dualled126" | "dual-led-126" => Ok(TopologyKind::DualLed126),
        other => Err(format!("invalid topology `{other}` (expected 63 or 126)")),
    }
}

// ---------------------------------------------------------------------------
// Strict virtual device verification (Safety Gate)
// ---------------------------------------------------------------------------

/// Verify that a [`DeviceSummary`] is strictly the project's virtual LampArray
/// keyboard device.
///
/// Requires ALL four conditions simultaneously:
/// 1. Hardware / instance ID identifies `ATKChromALampArray` (never a physical
///    `VID_...&PID_...` USB device such as a Razer keyboard).
/// 2. Container ID exactly matches [`PROJECT_VIRTUAL_CONTAINER`].
/// 3. `LampCount` is `63` or `126`.
/// 4. `LampArrayKind` is `Keyboard` (`1`).
pub fn verify_virtual_device_summary(device: &DeviceSummary) -> Result<TopologyKind, String> {
    if !has_virtual_hardware_id(device) {
        return Err(format!(
            "refusing device `{}`: hardware/instance id does not match `{PROJECT_VIRTUAL_HARDWARE_HINT}`",
            device.instance_id
        ));
    }

    let container = device.container_id.as_deref().ok_or_else(|| {
        format!(
            "refusing device `{}`: missing ContainerId (expected `{PROJECT_VIRTUAL_CONTAINER}`)",
            device.instance_id
        )
    })?;
    if !container.eq_ignore_ascii_case(PROJECT_VIRTUAL_CONTAINER) {
        return Err(format!(
            "refusing device `{}`: ContainerId `{container}` does not match `{PROJECT_VIRTUAL_CONTAINER}`",
            device.instance_id
        ));
    }

    if device.kind_raw != KIND_KEYBOARD {
        return Err(format!(
            "refusing device `{}`: LampArrayKind is `{}` ({}), expected Keyboard ({KIND_KEYBOARD})",
            device.instance_id, device.kind, device.kind_raw
        ));
    }

    let count = u16::try_from(device.lamp_count).unwrap_or(0);
    let topology = TopologyKind::all()
        .into_iter()
        .find(|kind| kind.lamp_count() == usize::from(count))
        .ok_or_else(|| {
            format!(
                "refusing device `{}`: LampCount {} is not 63 or 126",
                device.instance_id, device.lamp_count
            )
        })?;

    Ok(topology)
}

fn has_virtual_hardware_id(device: &DeviceSummary) -> bool {
    let hint = PROJECT_VIRTUAL_HARDWARE_HINT.to_ascii_uppercase();
    let instance_folded = device.instance_id.to_ascii_uppercase().replace('#', "\\");
    let instance_matches = instance_folded.contains("ROOT") && instance_folded.contains(&hint);
    let vhf_virtual = instance_folded.contains(r"HID\HID_DEVICE_SYSTEM_VHF")
        && !instance_folded.contains("VID_");
    let hw_matches = device
        .hardware_id
        .as_deref()
        .map(|hw| hw.to_ascii_uppercase().contains(&hint))
        .unwrap_or(false);
    instance_matches || vhf_virtual || hw_matches
}

/// Select and open the unique verified virtual LampArray device.
///
/// Refuses to run if the virtual device is not found or if multiple devices
/// match, and never opens any non-virtual LampArray device.
fn open_verified_virtual_device() -> Result<(DeviceSummary, TopologyKind, LampArray), String> {
    let devices = enumerate_devices()?;
    let mut verified: Vec<(DeviceSummary, TopologyKind)> = Vec::new();
    for device in devices {
        if let Ok(topology) = verify_virtual_device_summary(&device) {
            verified.push((device, topology));
        }
    }

    match verified.len() {
        0 => Err(format!(
            "refusing to run: virtual LampArray device (Hardware ID `{PROJECT_VIRTUAL_HARDWARE_HINT}`, \
             Container ID `{PROJECT_VIRTUAL_CONTAINER}`, Keyboard, 63 or 126 lamps) was not found. \
             Physical LampArray devices are never targeted. \
             Use `verify-roundtrip --mock` to run the in-memory self-test."
        )),
        1 => {
            let (summary, topology) = verified.remove(0);
            let array = fetch_device(&summary.instance_id)?;
            verify_opened_lamparray(&array, topology)?;
            Ok((summary, topology, array))
        }
        count => Err(format!(
            "refusing to run: found {count} matching virtual LampArray devices; expected exactly 1"
        )),
    }
}

/// Re-verify attributes directly on the opened WinRT `LampArray` handle before
/// issuing any color writes.
fn verify_opened_lamparray(
    array: &LampArray,
    expected_topology: TopologyKind,
) -> Result<(), String> {
    let kind = array
        .LampArrayKind()
        .map_err(|e| format!("cannot verify LampArrayKind on opened device: {e}"))?;
    if kind != LampArrayKind::Keyboard {
        return Err(format!(
            "refusing opened device: LampArrayKind is {:?}, expected Keyboard",
            kind.0
        ));
    }

    let lamp_count = array
        .LampCount()
        .map_err(|e| format!("cannot verify LampCount on opened device: {e}"))?;
    if lamp_count as usize != expected_topology.lamp_count() {
        return Err(format!(
            "refusing opened device: LampCount is {lamp_count}, expected {}",
            expected_topology.lamp_count()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Deterministic color generators
// ---------------------------------------------------------------------------

/// Generate a deterministic per-lamp test pattern with distinct RGB values per
/// lamp index so misrouted or swapped indices are immediately visible.
pub fn generate_test_pattern(lamp_count: usize) -> Vec<[u8; 3]> {
    (0..lamp_count)
        .map(|i| {
            let band = i % 6;
            let step = ((i * 37 + 40) % 216 + 40) as u8;
            match band {
                0 => [step, 0, 0],
                1 => [0, step, 0],
                2 => [0, 0, step],
                3 => [step, step / 2, 0],
                4 => [0, step, step / 2],
                _ => [step / 2, 0, step],
            }
        })
        .collect()
}

/// Generate a smooth RGB rainbow gradient across `[0, lamp_count)`.
pub fn generate_gradient(lamp_count: usize) -> Vec<[u8; 3]> {
    generate_gradient_with_phase(lamp_count, 0.0)
}

/// Generate a smooth RGB rainbow gradient shifted by `phase_turns` in `[0.0, 1.0)`.
pub fn generate_animation_frame(
    lamp_count: usize,
    frame_index: usize,
    total_frames: usize,
) -> Vec<[u8; 3]> {
    let phase = if total_frames == 0 {
        0.0
    } else {
        (frame_index % total_frames) as f32 / total_frames as f32
    };
    generate_gradient_with_phase(lamp_count, phase)
}

fn generate_gradient_with_phase(lamp_count: usize, phase_turns: f32) -> Vec<[u8; 3]> {
    if lamp_count == 0 {
        return Vec::new();
    }
    let denom = lamp_count.max(1) as f32;
    (0..lamp_count)
        .map(|i| {
            let hue = ((i as f32 / denom) + phase_turns).rem_euclid(1.0) * 360.0;
            hsv_to_rgb(hue, 1.0, 1.0)
        })
        .collect()
}

fn hsv_to_rgb(hue_deg: f32, sat: f32, val: f32) -> [u8; 3] {
    let c = val * sat;
    let h = hue_deg / 60.0;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = val - c;
    let (r1, g1, b1) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

// ---------------------------------------------------------------------------
// WinRT LampArray writers
// ---------------------------------------------------------------------------

fn to_winrt_colors(rgb: &[[u8; 3]]) -> Vec<Color> {
    rgb.iter()
        .map(|&[r, g, b]| Color {
            A: 255,
            R: r,
            G: g,
            B: b,
        })
        .collect()
}

fn write_colors_to_lamparray(array: &LampArray, rgb: &[[u8; 3]]) -> Result<(), String> {
    if let Ok(false) = array.IsEnabled() {
        let _ = array.SetIsEnabled(true);
    }
    let colors = to_winrt_colors(rgb);
    let indices: Vec<i32> = (0..rgb.len() as i32).collect();
    array
        .SetColorsForIndices(&colors, &indices)
        .map_err(|e| format!("LampArray::SetColorsForIndices failed: {e}"))
}

fn clear_lamparray(array: &LampArray) -> Result<(), String> {
    array
        .SetColor(Color {
            A: 255,
            R: 0,
            G: 0,
            B: 0,
        })
        .map_err(|e| format!("LampArray::SetColor failed: {e}"))
}

// ---------------------------------------------------------------------------
// Subcommand implementations
// ---------------------------------------------------------------------------

fn command_test_pattern(options: TestOptions) -> Result<(), String> {
    if options.mock {
        return Err("`test-pattern` targets the virtual LampArray device; use `verify-roundtrip --mock` for mock testing".into());
    }
    let (summary, topology, array) = open_verified_virtual_device()?;
    let pattern = generate_test_pattern(topology.lamp_count());

    clear_lamparray(&array)?;
    write_colors_to_lamparray(&array, &pattern)?;

    if options.json {
        println!(
            "{}",
            serde_json::json!({
                "command": "test-pattern",
                "instanceId": summary.instance_id,
                "lampCount": topology.lamp_count(),
                "sample": &pattern[..pattern.len().min(6)],
            })
        );
    } else {
        println!(
            "test-pattern: wrote {} lamps to {} (container {})",
            topology.lamp_count(),
            summary.instance_id,
            summary.container_id.as_deref().unwrap_or("?")
        );
        println!(
            "  first 3 lamps: #{:02x}{:02x}{:02x}, #{:02x}{:02x}{:02x}, #{:02x}{:02x}{:02x}",
            pattern[0][0],
            pattern[0][1],
            pattern[0][2],
            pattern[1][0],
            pattern[1][1],
            pattern[1][2],
            pattern[2][0],
            pattern[2][1],
            pattern[2][2],
        );
    }
    Ok(())
}

fn command_test_gradient(options: TestOptions) -> Result<(), String> {
    if options.mock {
        return Err("`test-gradient` targets the virtual LampArray device; use `verify-roundtrip --mock` for mock testing".into());
    }
    let (summary, topology, array) = open_verified_virtual_device()?;
    let gradient = generate_gradient(topology.lamp_count());

    write_colors_to_lamparray(&array, &gradient)?;

    if options.json {
        println!(
            "{}",
            serde_json::json!({
                "command": "test-gradient",
                "instanceId": summary.instance_id,
                "lampCount": topology.lamp_count(),
                "first": gradient.first(),
                "last": gradient.last(),
            })
        );
    } else {
        println!(
            "test-gradient: wrote {}-lamp rainbow gradient to {}",
            topology.lamp_count(),
            summary.instance_id
        );
    }
    Ok(())
}

fn command_test_animation(options: TestOptions) -> Result<(), String> {
    if options.mock {
        return Err("`test-animation` targets the virtual LampArray device; use `verify-roundtrip --mock` for mock testing".into());
    }
    let (summary, topology, array) = open_verified_virtual_device()?;
    let fps = options.fps.unwrap_or(DEFAULT_ANIMATION_FPS);
    let total_frames = options.frames.unwrap_or(DEFAULT_ANIMATION_FRAMES);
    let frame_period = Duration::from_secs_f64(1.0 / f64::from(fps));

    let started = Instant::now();
    for frame_idx in 0..total_frames {
        let frame_start = Instant::now();
        let frame = generate_animation_frame(topology.lamp_count(), frame_idx, total_frames);
        write_colors_to_lamparray(&array, &frame)?;

        let elapsed = frame_start.elapsed();
        if elapsed < frame_period {
            std::thread::sleep(frame_period - elapsed);
        }
    }
    let total_elapsed = started.elapsed();
    let achieved_fps = total_frames as f64 / total_elapsed.as_secs_f64().max(1e-6);

    if options.json {
        println!(
            "{}",
            serde_json::json!({
                "command": "test-animation",
                "instanceId": summary.instance_id,
                "lampCount": topology.lamp_count(),
                "frames": total_frames,
                "targetFps": fps,
                "achievedFps": achieved_fps,
                "elapsedMs": total_elapsed.as_secs_f64() * 1000.0,
            })
        );
    } else {
        println!(
            "test-animation: sent {} frames to {} ({} lamps) in {:.1} ms ({:.1} fps, target {} fps)",
            total_frames,
            summary.instance_id,
            topology.lamp_count(),
            total_elapsed.as_secs_f64() * 1000.0,
            achieved_fps,
            fps
        );
    }
    Ok(())
}

fn command_verify_roundtrip(options: TestOptions) -> Result<(), String> {
    if options.mock {
        return run_verify_roundtrip_mock(options);
    }

    let (summary, topology, array) = open_verified_virtual_device()?;
    let mut client = WindowsDriverClient::connect()
        .map_err(|e| format!("cannot connect to virtual LampArray driver IOCTL interface: {e}"))?;

    // Snapshot the current non-destructive frame sequence before writing so we
    // only accept a newly committed frame produced after our write.
    let baseline = match client.next_frame() {
        Ok(frame) if frame.frame_valid => Some((frame.device_epoch, frame.frame_sequence)),
        Ok(_) | Err(DriverError::NotFound) => None,
        Err(error) => return Err(format!("driver IOCTL GET_FRAME failed: {error}")),
    };

    let expected = generate_test_pattern(topology.lamp_count());
    write_colors_to_lamparray(&array, &expected)?;

    let deadline = Instant::now() + ROUNDTRIP_POLL_TIMEOUT;
    let frame = loop {
        match client.next_frame() {
            Ok(frame) => {
                let is_new = frame.frame_valid
                    && baseline.map_or(true, |prev| {
                        (frame.device_epoch, frame.frame_sequence) != prev
                    });
                if is_new && verify_frame_matches(&expected, &frame).is_ok() {
                    break frame;
                }
            }
            Err(DriverError::NotFound) => {}
            Err(error) => return Err(format!("driver IOCTL GET_FRAME failed: {error}")),
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out after {} ms waiting for matching DriverFrame from `{}`",
                ROUNDTRIP_POLL_TIMEOUT.as_millis(),
                summary.instance_id
            ));
        }
        std::thread::sleep(ROUNDTRIP_POLL_INTERVAL);
    };

    if options.json {
        println!(
            "{}",
            serde_json::json!({
                "command": "verify-roundtrip",
                "mode": "hardware-virtual",
                "instanceId": summary.instance_id,
                "lampCount": frame.lamp_count(),
                "sequence": frame.frame_sequence,
                "matched": true,
            })
        );
    } else {
        println!(
            "verify-roundtrip: PASS — {} lamps matched DriverFrame #{} on {}",
            frame.lamp_count(),
            frame.frame_sequence,
            summary.instance_id
        );
    }
    Ok(())
}

fn run_verify_roundtrip_mock(options: TestOptions) -> Result<(), String> {
    let topology = options.topology.unwrap_or(TopologyKind::Keyboard63);
    let mut client = MockDriverClient::new(topology);
    let expected = generate_test_pattern(topology.lamp_count());
    verify_roundtrip_with_mock_client(&mut client, &expected)?;

    if options.json {
        println!(
            "{}",
            serde_json::json!({
                "command": "verify-roundtrip",
                "mode": "mock",
                "lampCount": topology.lamp_count(),
                "matched": true,
            })
        );
    } else {
        println!(
            "[MOCK] verify-roundtrip: PASS — {} lamps matched MockDriverClient DriverFrame (no hardware touched)",
            topology.lamp_count()
        );
    }
    Ok(())
}

/// Commit `expected` into `MockDriverClient`, read it back via `DriverClient::next_frame`,
/// and verify every lamp matches.
pub fn verify_roundtrip_with_mock_client(
    client: &mut MockDriverClient,
    expected: &[[u8; 3]],
) -> Result<DriverFrame, String> {
    client
        .server_mut()
        .commit(expected, FrameFlags::empty(), 0)
        .map_err(|e| format!("mock commit failed: {e}"))?;
    let frame = client
        .next_frame()
        .map_err(|e| format!("mock next_frame failed: {e}"))?;
    verify_frame_matches(expected, &frame)?;
    Ok(frame)
}

/// Verify that a received [`DriverFrame`] is complete and matches `expected` RGB
/// values lamp-for-lamp.
pub fn verify_frame_matches(expected: &[[u8; 3]], frame: &DriverFrame) -> Result<(), String> {
    if !frame.is_complete() {
        return Err("received DriverFrame is not marked complete".into());
    }
    let got = frame.colors();
    if got.len() != expected.len() {
        return Err(format!(
            "lamp count mismatch: expected {}, got {}",
            expected.len(),
            got.len()
        ));
    }
    for (idx, (exp, act)) in expected.iter().zip(got.iter()).enumerate() {
        if exp != act {
            return Err(format!(
                "lamp {idx} mismatch: expected #{:02x}{:02x}{:02x}, got #{:02x}{:02x}{:02x}",
                exp[0], exp[1], exp[2], act[0], act[1], act[2]
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const RAZER_HUNTSMAN: &str =
        r"\\?\HID#VID_1532&PID_02A7&MI_04#8&2b1c2d3e&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    const VIRTUAL_INSTANCE: &str = r"ROOT\ATKChromaLampArray\0000";

    fn make_summary(
        instance_id: &str,
        container_id: Option<&str>,
        kind_raw: i32,
        lamp_count: i32,
    ) -> DeviceSummary {
        DeviceSummary {
            instance_id: instance_id.to_string(),
            container_id: container_id.map(str::to_string),
            hardware_id: crate::lamparray_cmd::hardware_id_of(instance_id),
            kind_raw,
            kind: crate::lamparray_cmd::kind_label(kind_raw).to_string(),
            lamp_count,
            ..Default::default()
        }
    }

    #[test]
    fn safety_gate_accepts_verified_virtual_device_63_and_126() {
        let dev63 = make_summary(
            VIRTUAL_INSTANCE,
            Some(PROJECT_VIRTUAL_CONTAINER),
            KIND_KEYBOARD,
            63,
        );
        assert_eq!(
            verify_virtual_device_summary(&dev63),
            Ok(TopologyKind::Keyboard63)
        );

        let dev126 = make_summary(
            r"ROOT#ATKChromALampArray#0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
            Some("F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02"),
            KIND_KEYBOARD,
            126,
        );
        assert_eq!(
            verify_virtual_device_summary(&dev126),
            Ok(TopologyKind::DualLed126)
        );
    }

    #[test]
    fn safety_gate_never_accepts_razer_or_other_physical_keyboards() {
        // Even if a physical keyboard had 63 lamps or matching container ID,
        // the hardware/instance ID check must reject it.
        let razer = make_summary(
            RAZER_HUNTSMAN,
            Some(PROJECT_VIRTUAL_CONTAINER),
            KIND_KEYBOARD,
            63,
        );
        assert!(verify_virtual_device_summary(&razer).is_err());

        let razer_real = make_summary(
            RAZER_HUNTSMAN,
            Some("11111111-2222-3333-4444-555555555555"),
            KIND_KEYBOARD,
            86,
        );
        assert!(verify_virtual_device_summary(&razer_real).is_err());
    }

    #[test]
    fn safety_gate_requires_exact_container_id_kind_and_lamp_count() {
        let no_container = make_summary(VIRTUAL_INSTANCE, None, KIND_KEYBOARD, 63);
        assert!(verify_virtual_device_summary(&no_container).is_err());

        let wrong_container = make_summary(
            VIRTUAL_INSTANCE,
            Some("00000000-0000-0000-0000-000000000000"),
            KIND_KEYBOARD,
            63,
        );
        assert!(verify_virtual_device_summary(&wrong_container).is_err());

        let wrong_kind = make_summary(
            VIRTUAL_INSTANCE,
            Some(PROJECT_VIRTUAL_CONTAINER),
            2, // Mouse
            63,
        );
        assert!(verify_virtual_device_summary(&wrong_kind).is_err());

        let wrong_count = make_summary(
            VIRTUAL_INSTANCE,
            Some(PROJECT_VIRTUAL_CONTAINER),
            KIND_KEYBOARD,
            86,
        );
        assert!(verify_virtual_device_summary(&wrong_count).is_err());
    }

    #[test]
    fn generators_produce_expected_lengths_and_variations() {
        let p63 = generate_test_pattern(63);
        assert_eq!(p63.len(), 63);
        assert_ne!(p63[0], p63[1]);

        let g126 = generate_gradient(126);
        assert_eq!(g126.len(), 126);
        assert_ne!(g126[0], g126[42]);

        let f0 = generate_animation_frame(63, 0, 30);
        let f5 = generate_animation_frame(63, 5, 30);
        assert_eq!(f0.len(), 63);
        assert_ne!(f0, f5);
    }

    #[test]
    fn mock_roundtrip_verifies_63_and_126_patterns() {
        for topology in [TopologyKind::Keyboard63, TopologyKind::DualLed126] {
            let mut client = MockDriverClient::new(topology);
            let pattern = generate_test_pattern(topology.lamp_count());
            let frame = verify_roundtrip_with_mock_client(&mut client, &pattern)
                .expect("mock roundtrip should pass");
            assert_eq!(frame.colors(), pattern.as_slice());
        }
    }

    #[test]
    fn verify_frame_matches_detects_corrupted_lamp() {
        let mut client = MockDriverClient::new(TopologyKind::Keyboard63);
        let mut sent = generate_test_pattern(63);
        client
            .server_mut()
            .commit(&sent, FrameFlags::empty(), 0)
            .unwrap();
        let frame = client.next_frame().unwrap();

        sent[17] = [sent[17][0].wrapping_add(1), sent[17][1], sent[17][2]];
        let err = verify_frame_matches(&sent, &frame).unwrap_err();
        assert!(err.contains("lamp 17 mismatch"), "{err}");
    }
}
