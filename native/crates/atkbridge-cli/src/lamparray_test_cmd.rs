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
    DriverClient, DriverFrame, FrameFlags, MockDriverClient, VhfDiagnostics,
};
use bridge_core::windows_transport::WindowsDriverClient;
use lamparray::TopologyKind;
use windows::Devices::Lights::{LampArray, LampArrayKind};
use windows::UI::Color;

use crate::lamparray_cmd::{
    enumerate_interfaces, fetch_device_with_pump, read_array_properties, DeviceSummary,
    KIND_KEYBOARD, PROJECT_VIRTUAL_CONTAINER, PROJECT_VIRTUAL_HARDWARE_HINT,
};

pub(crate) mod studio;
const DEFAULT_ANIMATION_FPS: u32 = 30;
const MIN_ANIMATION_FPS: u32 = 1;
const MAX_ANIMATION_FPS: u32 = 60;
const DEFAULT_ANIMATION_FRAMES: usize = 30;
const MAX_ANIMATION_FRAMES: usize = 600;
const ROUNDTRIP_POLL_TIMEOUT: Duration = Duration::from_secs(2);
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
    verify_virtual_identity(device)?;
    if device.kind_raw != KIND_KEYBOARD {
        return Err(format!(
            "refusing device `{}`: LampArrayKind is `{}` ({}), expected Keyboard ({KIND_KEYBOARD})",
            device.instance_id, device.kind, device.kind_raw
        ));
    }
    TopologyKind::all()
        .into_iter()
        .find(|kind| kind.lamp_count() as i32 == device.lamp_count)
        .ok_or_else(|| {
            format!(
                "refusing device {}: LampCount {} is not 63 or 126",
                device.instance_id, device.lamp_count
            )
        })
}

fn verify_virtual_identity(device: &DeviceSummary) -> Result<(), String> {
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

    Ok(())
}

fn has_virtual_hardware_id(device: &DeviceSummary) -> bool {
    let path = device.instance_id.to_ascii_uppercase().replace('#', "\\");
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let mut segments = path.split('\\');
    let (Some(bus), Some(model), Some(instance)) =
        (segments.next(), segments.next(), segments.next())
    else {
        return false;
    };
    if instance.is_empty() || path.contains("VID_") || path.contains("PID_") {
        return false;
    }
    match bus {
        "ROOT" => model.eq_ignore_ascii_case(PROJECT_VIRTUAL_HARDWARE_HINT),
        "HID" => {
            model == "HID_DEVICE_SYSTEM_VHF"
                || model
                    .strip_prefix("HID_DEVICE_SYSTEM_VHF&COL")
                    .is_some_and(|n| n.len() == 2 && n.bytes().all(|c| c.is_ascii_hexdigit()))
        }
        _ => false,
    }
}

/// Select and open the unique verified virtual LampArray device.
///
/// Refuses to run if the virtual device is not found or if multiple devices
/// match, and never opens any non-virtual LampArray device.
fn open_verified_virtual_device() -> Result<(DeviceSummary, TopologyKind, LampArray), String> {
    open_virtual_interface(
        select_virtual_interface(enumerate_interfaces()?)?,
        || Ok(()),
    )
}

fn select_virtual_interface(devices: Vec<DeviceSummary>) -> Result<DeviceSummary, String> {
    let mut verified = devices
        .into_iter()
        .filter(|d| verify_virtual_identity(d).is_ok())
        .collect::<Vec<_>>();
    match verified.len() {
        0 => Err(format!(
            "refusing to run: virtual LampArray device (Hardware ID `{PROJECT_VIRTUAL_HARDWARE_HINT}`, \
             Container ID `{PROJECT_VIRTUAL_CONTAINER}`, Keyboard, 63 or 126 lamps) was not found. \
             Physical LampArray devices are never targeted. \
             Use `verify-roundtrip --mock` to run the in-memory self-test."
        )),
        1 => Ok(verified.remove(0)),
        count => Err(format!(
            "refusing to run: found {count} matching virtual LampArray devices; expected exactly 1"
        )),
    }
}

fn open_virtual_interface(
    mut summary: DeviceSummary,
    pump: impl FnMut() -> Result<(), String>,
) -> Result<(DeviceSummary, TopologyKind, LampArray), String> {
    verify_virtual_identity(&summary)?;
    let array = fetch_device_with_pump(&summary.instance_id, pump)?;
    let id = array
        .DeviceId()
        .map_err(|e| format!("LampArray DeviceId: {e}"))?;
    if !id
        .to_string_lossy()
        .eq_ignore_ascii_case(&summary.instance_id)
    {
        return Err("refusing opened LampArray with a different DeviceId".into());
    }
    let mut problems = Vec::new();
    read_array_properties(&mut summary, &array, &mut problems);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let topology = verify_virtual_device_summary(&summary)?;
    verify_opened_lamparray(&array, topology)?;
    Ok((summary, topology, array))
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
    if !array.IsEnabled().map_err(|e| e.to_string())? {
        array
            .SetIsEnabled(true)
            .map_err(|e| format!("enable failed: {e}"))?;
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

fn fresh(valid: bool, baseline: Option<(u32, u32)>, current: (u32, u32)) -> bool {
    valid
        && current.1 != 0
        && baseline.is_none_or(|(epoch, seq)| {
            epoch == current.0 && (current.1.wrapping_sub(seq) as i32) > 0
        })
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FocusState {
    pid: u32,
    session_id: u32,
    user_interactive: bool,
    hwnd: usize,
    foreground: usize,
    foreground_pid: u32,
}

impl FocusState {
    fn owns_foreground(&self) -> bool {
        self.session_id != 0
            && self.user_interactive
            && self.hwnd != 0
            && self.hwnd == self.foreground
            && self.pid == self.foreground_pid
    }
}

use windows::Win32::{
    Foundation::{HANDLE, HWND},
    System::{
        RemoteDesktop::ProcessIdToSessionId,
        StationsAndDesktops::{
            GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
        },
    },
    UI::WindowsAndMessaging::*,
};

struct FocusWindow {
    hwnd: HWND,
    session_id: u32,
    interactive: bool,
}

impl FocusWindow {
    fn open() -> Result<Self, String> {
        use windows::core::w;
        let mut session_id = 0;
        let mut flags = USEROBJECTFLAGS::default();
        // SAFETY: query the current process and its borrowed window station.
        // The flags buffer lives through the synchronous query.
        unsafe {
            ProcessIdToSessionId(std::process::id(), &mut session_id)
                .map_err(|e| format!("ProcessIdToSessionId: {e}"))?;
            let station = GetProcessWindowStation().map_err(|e| format!("window station: {e}"))?;
            GetUserObjectInformationW(
                HANDLE(station.0),
                UOI_FLAGS,
                Some(std::ptr::addr_of_mut!(flags).cast()),
                std::mem::size_of_val(&flags) as u32,
                None,
            )
            .map_err(|e| format!("window station flags: {e}"))?;
        }
        const WSF_VISIBLE: u32 = 1;
        let interactive = flags.dwFlags & WSF_VISIBLE != 0;
        if session_id == 0 || !interactive {
            return Err(format!(
                "interactive desktop required: session={session_id} userInteractive={interactive}"
            ));
        }
        // Use a real, owned top-level HWND. A console can be hosted by another
        // process, and a scheduled task starting successfully says nothing
        // about which process Windows actually put in the foreground.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                w!("STATIC"),
                w!("ATK M3  |  Click here to verify the virtual keyboard"),
                WS_CAPTION | WS_SYSMENU | WS_VISIBLE | WINDOW_STYLE(0x0101), // SS_NOTIFY | SS_CENTER
                100,
                100,
                510,
                128,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|e| format!("M3 window: {e}"))?;
        let window = Self {
            hwnd,
            session_id,
            interactive,
        };
        // Request focus once using normal Windows foreground policy. If it
        // declines, keep the message loop alive for a real click or close.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
        }
        let end = Instant::now() + Duration::from_secs(45);
        let mut last = None;
        loop {
            let state = window.sample()?;
            if last != Some(state.foreground) {
                eprintln!("M3 focus {}", serde_json::json!(state));
                last = Some(state.foreground);
            }
            if state.owns_foreground() {
                eprintln!(
                    "M3 foreground confirmed pid={} hwnd={} session={}",
                    state.pid, state.hwnd, state.session_id
                );
                return Ok(window);
            }
            if Instant::now() >= end {
                return Err(format!("M3 foreground timeout: {state:?}"));
            }
            std::thread::sleep(ROUNDTRIP_POLL_INTERVAL);
        }
    }

    fn sample(&self) -> Result<FocusState, String> {
        // SAFETY: messages are pumped on the creating thread. No pointer to a
        // message or a process id escapes its Win32 call.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !IsWindow(Some(self.hwnd)).as_bool() || !IsWindowVisible(self.hwnd).as_bool() {
                return Err("M3 window closed or hidden".into());
            }
            let foreground = GetForegroundWindow();
            let mut foreground_pid = 0;
            if !foreground.is_invalid() {
                GetWindowThreadProcessId(foreground, Some(&mut foreground_pid));
            }
            Ok(FocusState {
                pid: std::process::id(),
                session_id: self.session_id,
                user_interactive: self.interactive,
                hwnd: self.hwnd.0 as usize,
                foreground: foreground.0 as usize,
                foreground_pid,
            })
        }
    }

    fn require_active(&self) -> Result<FocusState, String> {
        let state = self.sample()?;
        if state.owns_foreground() {
            Ok(state)
        } else {
            Err(format!("M3 lost foreground: {state:?}"))
        }
    }
}

impl Drop for FocusWindow {
    fn drop(&mut self) {
        // SAFETY: only this thread owns the window. A user may already have closed it.
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn color_callback(before: &VhfDiagnostics, after: &VhfDiagnostics) -> bool {
    let advanced = |old: u32, new: u32| (new.wrapping_sub(old) as i32) > 0;
    let color = matches!(
        (after.last_report_id, after.last_len),
        (4, 50 | 51) | (5, 9 | 10)
    );
    color
        && after.last_stage == 3
        && after.last_completion == 0
        && after.vhf_return >= 0
        && advanced(before.sequence, after.sequence)
        && (advanced(before.set_feature, after.set_feature)
            || advanced(before.write_report, after.write_report))
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    diag: VhfDiagnostics,
    committed: u32,
    rejected: u32,
    last_rejected_status: i32,
    last_rejected_report_id: u32,
    autonomous: bool,
}

impl Snapshot {
    fn read(client: &mut WindowsDriverClient) -> Result<Self, String> {
        let diag = client
            .vhf_diagnostics()
            .map_err(|e| format!("GET_DIAGNOSTICS: {e}"))?;
        let state = client.state().map_err(|e| format!("GET_STATE: {e}"))?;
        Ok(Self {
            diag,
            committed: state.committed_frames,
            rejected: state.rejected_reports,
            last_rejected_status: state.last_rejected_status,
            last_rejected_report_id: state.last_rejected_report_id,
            autonomous: state.autonomous_mode,
        })
    }
}

fn available(array: &LampArray) -> Result<bool, String> {
    if !array
        .IsConnected()
        .map_err(|e| format!("IsConnected: {e}"))?
    {
        return Err("LampArray disconnected".into());
    }
    array.IsAvailable().map_err(|e| format!("IsAvailable: {e}"))
}

fn connect_driver() -> Result<WindowsDriverClient, String> {
    let paths = WindowsDriverClient::device_paths_for_diagnostics()
        .map_err(|e| format!("cannot locate driver control interface: {e}"))?;
    let [path] = paths.as_slice() else {
        return Err(format!(
            "expected exactly one virtual driver control interface, got {}",
            paths.len()
        ));
    };
    WindowsDriverClient::open_overlapped(path)
        .map_err(|e| format!("cannot open virtual LampArray driver: {e}"))
}

/// Can also run in a noninteractive PowerShell Direct session. Never open
/// WinRT here: activating a controller would disturb the experiment.
pub(crate) fn driver_snapshot() -> Result<(), String> {
    let mut client = connect_driver()?;
    let state = Snapshot::read(&mut client)?;
    let frame = client.next_frame().map_err(|e| format!("GET_FRAME: {e}"))?;
    println!(
        "{}",
        serde_json::json!({
            "command":"driver-snapshot", "mode":"hardware-virtual", "snapshot":state,
            "sequence":frame.frame_sequence, "deviceEpoch":frame.device_epoch,
            "flags":frame.flags.bits(), "valid":frame.frame_valid,
            "lampCount":frame.lamp_count(), "rgb":frame.colors(),
        })
    );
    Ok(())
}

fn command_verify_roundtrip(options: TestOptions) -> Result<(), String> {
    if options.mock {
        return run_verify_roundtrip_mock(options);
    }
    let target = select_virtual_interface(enumerate_interfaces()?)?;
    let mut client = connect_driver()?;
    let info = client.info().map_err(|e| format!("GET_INFO: {e}"))?;
    let initial = Snapshot::read(&mut client)?;
    eprintln!(
        "M3 initial {}",
        serde_json::json!({"instanceId":target.instance_id,
        "abi":info.abi_version, "lampCount":info.lamp_count, "snapshot":initial})
    );
    let result = verify_in_foreground(options, target, &mut client, info.topology);
    if result.is_err() {
        match Snapshot::read(&mut client) {
            Ok(snapshot) => eprintln!("M3 final {}", serde_json::json!(snapshot)),
            Err(e) => eprintln!("M3 final snapshot failed: {e}"),
        }
    }
    result
}

fn verify_in_foreground(
    options: TestOptions,
    target: DeviceSummary,
    client: &mut WindowsDriverClient,
    driver_topology: TopologyKind,
) -> Result<(), String> {
    let focus = FocusWindow::open()?;
    let opening = Instant::now();
    let (console, remote) = unsafe {
        (
            windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId(),
            GetSystemMetrics(SM_REMOTESESSION) != 0,
        )
    };
    eprintln!("M3 FromIdAsync starting consoleSessionId={console} remoteSession={remote}");
    let (summary, topology, array) =
        open_virtual_interface(target, || focus.require_active().map(|_| ()))?;
    eprintln!(
        "M3 FromIdAsync opened in {} ms",
        opening.elapsed().as_millis()
    );
    if topology != driver_topology
        || options
            .topology
            .is_some_and(|requested| requested != topology)
    {
        return Err(format!(
            "topology mismatch: WinRT {topology:?}, driver {driver_topology:?}, requested {:?}",
            options.topology
        ));
    }
    let end = Instant::now() + Duration::from_secs(5);
    let mut last_available = None;
    loop {
        focus.require_active()?;
        let ready = available(&array)?;
        if last_available != Some(ready) {
            eprintln!(
                "M3 control available={ready} enabled={:?} brightness={:?} minUpdateMs={}",
                array.IsEnabled(),
                array.BrightnessLevel(),
                summary.min_update_interval_ms
            );
            last_available = Some(ready);
        }
        if ready {
            break;
        }
        if Instant::now() >= end {
            return Err("LampArray control unavailable for 5s despite foreground ownership".into());
        }
        std::thread::sleep(ROUNDTRIP_POLL_INTERVAL);
    }

    let baseline = client
        .next_frame()
        .map_err(|e| format!("baseline GET_FRAME: {e}"))?;
    let before = Snapshot::read(client)?;
    let mut expected = generate_test_pattern(topology.lamp_count());
    // A repeated identical pattern may be elided by the Windows compositor.
    // Change every index if the last committed frame already has this pattern.
    if baseline.frame_valid && baseline.colors() == expected {
        expected.rotate_left(1);
    }
    let start_focus = focus.require_active()?;
    if !available(&array)? {
        return Err("lost LampArray control before write".into());
    }
    eprintln!(
        "M3 before {}",
        serde_json::json!({"focus":start_focus, "snapshot":before,
        "sequence":baseline.frame_sequence,"epoch":baseline.device_epoch, "valid":baseline.frame_valid})
    );
    let started = Instant::now();
    write_colors_to_lamparray(&array, &expected)?;
    let deadline = started + ROUNDTRIP_POLL_TIMEOUT;
    let mut observed = String::from("no fresh valid frame");
    let mut last_seen = None;
    loop {
        let current_focus = focus.require_active()?;
        if !available(&array)? {
            return Err("lost LampArray control after write".into());
        }
        let frame = client
            .next_frame_cancellable(None, Some(Duration::from_millis(250)))
            .map_err(|e| format!("GET_FRAME: {e}"))?;
        let key = (frame.device_epoch, frame.frame_sequence);
        if frame.device_epoch != baseline.device_epoch
            || frame.topology_version != baseline.topology_version
        {
            return Err("device or topology changed during M3".into());
        }
        if fresh(
            frame.frame_valid,
            Some((baseline.device_epoch, baseline.frame_sequence)),
            key,
        ) {
            let after = Snapshot::read(client)?;
            if last_seen != Some(key) {
                eprintln!(
                    "M3 frame {}",
                    serde_json::json!({"sequence":frame.frame_sequence,
                    "flags":frame.flags.bits(), "rgb":frame.colors(), "snapshot":after})
                );
                last_seen = Some(key);
            }
            match verify_frame_matches(&expected, &frame) {
                Err(e) => observed = format!("sequence {}: {e}", frame.frame_sequence),
                Ok(()) if after.rejected != before.rejected => {
                    return Err(format!("driver rejected reports: {after:?}"))
                }
                Ok(())
                    if !color_callback(&before.diag, &after.diag)
                        || (after.committed.wrapping_sub(before.committed) as i32) <= 0 =>
                {
                    observed =
                        format!("RGB matched, waiting for color callback and commit: {after:?}");
                }
                Ok(()) => {
                    let end_focus = focus.require_active()?;
                    if !available(&array)? {
                        return Err("lost LampArray control at verification".into());
                    }
                    if options.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "command":"verify-roundtrip","mode":"hardware-virtual",
                                "instanceId":summary.instance_id,"containerId":summary.container_id,
                                "lampCount":frame.lamp_count(),"sequence":frame.frame_sequence,
                                "baselineSequence":baseline.frame_sequence, "deviceEpoch":frame.device_epoch,
                                "stateSequence":frame.state_sequence, "timestamp100ns":frame.timestamp_100ns,
                                "flags":frame.flags.bits(), "valid":frame.frame_valid, "matched":true,
                                "expected":expected, "received":frame.colors(),
                                "before":before,"after":after,"focus":start_focus,"endFocus":end_focus,
                            "consoleSessionId":console,"remoteSession":remote,
                            "available":true,"elapsedMs":started.elapsed().as_millis(),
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
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            let after = Snapshot::read(client)?;
            eprintln!(
                "M3 timeout {}",
                serde_json::json!({"focus":current_focus, "snapshot":after,
                "sequence":frame.frame_sequence, "valid":frame.frame_valid, "expected":expected})
            );
            return Err(format!(
                "timed out after {} ms: {observed}; baseline={}, last={}",
                started.elapsed().as_millis(),
                baseline.frame_sequence,
                frame.frame_sequence
            ));
        }
        std::thread::sleep(ROUNDTRIP_POLL_INTERVAL);
    }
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
    if !frame.frame_valid || frame.frame_sequence == 0 {
        return Err("received DriverFrame has no valid commit".into());
    }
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
    use bridge_core::driver_ipc::VhfDiagnostics;

    #[test]
    fn proof_requires_a_completed_color_callback_not_an_enumeration_or_release() {
        let before = VhfDiagnostics {
            sequence: 131,
            get_feature: 64,
            set_feature: 67,
            write_report: 0,
            last_report_id: 5,
            last_len: 10,
            last_completion: 0,
            vhf_return: 259,
            last_stage: 3,
        };
        let after = VhfDiagnostics {
            sequence: 139,
            set_feature: 75,
            last_report_id: 4,
            last_len: 51,
            ..before
        };
        assert!(color_callback(&before, &after));
        assert!(color_callback(
            &before,
            &VhfDiagnostics {
                write_report: 8,
                set_feature: 67,
                ..after
            }
        ));
        for bad in [
            before,
            VhfDiagnostics {
                sequence: 131,
                ..after
            },
            VhfDiagnostics {
                sequence: 12,
                set_feature: 7,
                ..after
            },
            VhfDiagnostics {
                get_feature: 72,
                set_feature: 67,
                ..after
            },
            VhfDiagnostics {
                last_report_id: 6,
                last_len: 2,
                ..after
            },
            VhfDiagnostics {
                last_report_id: 2,
                last_len: 3,
                ..after
            },
            VhfDiagnostics {
                last_len: 3,
                ..after
            },
            VhfDiagnostics {
                last_completion: -1073741811,
                ..after
            },
            VhfDiagnostics {
                last_stage: 1,
                ..after
            },
        ] {
            assert!(!color_callback(&before, &bad), "{bad:?}");
        }
    }

    #[test]
    fn only_the_visible_writer_in_an_interactive_session_can_proceed() {
        let focus = FocusState {
            session_id: 1,
            user_interactive: true,
            pid: 101,
            hwnd: 42,
            foreground: 42,
            foreground_pid: 101,
        };
        assert!(focus.owns_foreground());
        for invalid in [
            FocusState {
                session_id: 0,
                ..focus
            },
            FocusState {
                user_interactive: false,
                ..focus
            },
            FocusState {
                foreground_pid: 102,
                ..focus
            },
            FocusState {
                foreground: 43,
                ..focus
            },
            FocusState {
                hwnd: 0,
                foreground: 0,
                ..focus
            },
        ] {
            assert!(!invalid.owns_foreground());
        }
    }

    #[test]
    fn m3_requires_new_valid_snapshot_even_if_colors_match() {
        assert!(!fresh(true, Some((3, 7)), (3, 7)));
        assert!(!fresh(false, None, (3, 8)));
        // This run must not silently switch to a re-created device.
        assert!(!fresh(true, Some((3, 7)), (4, 7)));
        assert!(fresh(true, Some((3, 7)), (3, 8)));
    }

    #[test]
    fn stale_or_regressing_sequence_cannot_pass_a_repeated_pattern() {
        assert!(!fresh(true, Some((3, 7)), (3, 6)));
        assert!(!fresh(true, None, (3, 0)));
        assert!(fresh(true, Some((3, u32::MAX)), (3, 1)));
        assert!(fresh(true, None, (3, 1)));
    }

    #[test]
    fn complete_bits_and_matching_colors_do_not_make_an_invalid_frame_valid() {
        let colors = generate_test_pattern(63);
        let mut frame =
            DriverFrame::new(1, 10, false, FrameFlags::COMPLETE, colors.clone()).unwrap();
        frame.frame_valid = false;
        assert!(verify_frame_matches(&colors, &frame).is_err());
    }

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
    fn vhf_gate_checks_the_device_segment_not_incidental_path_text() {
        let observed = r"\\?\HID#HID_DEVICE_SYSTEM_VHF&Col01#2&127c6283&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let summary = |path| make_summary(path, Some(PROJECT_VIRTUAL_CONTAINER), KIND_KEYBOARD, 63);
        assert_eq!(
            verify_virtual_device_summary(&summary(observed)),
            Ok(TopologyKind::Keyboard63)
        );
        for path in [
            r"\\?\HID#HID_DEVICE_SYSTEM_VHF_OTHER&Col01#2",
            r"\\?\USB#HID#HID_DEVICE_SYSTEM_VHF&Col01#2",
            r"\\?\HID#VID_1532&PID_0001#ROOT#ATKChromaLampArray",
            r"ROOT\ATKChromaLampArray_backup\0000",
        ] {
            assert!(
                verify_virtual_device_summary(&summary(path)).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn interface_selection_precedes_opening_and_refuses_ambiguity() {
        let project = make_summary(VIRTUAL_INSTANCE, Some(PROJECT_VIRTUAL_CONTAINER), 0, 0);
        let physical = make_summary(
            RAZER_HUNTSMAN,
            Some(PROJECT_VIRTUAL_CONTAINER),
            KIND_KEYBOARD,
            63,
        );
        assert!(select_virtual_interface(vec![]).is_err());
        assert!(select_virtual_interface(vec![physical.clone()]).is_err());
        assert_eq!(
            select_virtual_interface(vec![physical, project.clone()]).unwrap(),
            project
        );
        assert!(select_virtual_interface(vec![project.clone(), project]).is_err());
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
