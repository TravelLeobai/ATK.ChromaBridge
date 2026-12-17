//! Bounded colour-only verification. No board settings or special indicator writes.
use super::{restore, AtkSession, Duration, Instant, Options};
use atk_protocol::{
    rgb_stream::ColorFrame,
    velota::{velota_reports, velota_reports_planes},
};
use serde_json::{json, Value};
use std::{fs, io::Write, sync::atomic::Ordering, thread};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Frame = Vec<[u8; 3]>;

/// Default gray codes for `velota-test gamma`.
const DEFAULT_GAMMA_LEVELS: [u8; 6] = [16, 32, 64, 128, 192, 255];

#[derive(Debug, Clone, PartialEq)]
enum Mode {
    Esc,
    Contrast,
    Live(String),
    /// Per-key colour split between the two wire passes (`upper` / `lower`).
    Plane(String),
    /// Gray blocks, one contiguous key range per level.
    Gamma(Vec<u8>),
    /// Write-cost experiment: serial vs overlapped pair vs overlapped batch.
    Pipeline(String),
}

fn parse_mode(args: &[String]) -> Result<Mode> {
    match args {
        [mode] if mode == "esc" => Ok(Mode::Esc),
        [mode] if mode == "contrast" => Ok(Mode::Contrast),
        [mode, path] if mode == "live" => Ok(Mode::Live(path.clone())),
        [mode, path] if mode == "plane" => Ok(Mode::Plane(path.clone())),
        [mode] if mode == "gamma" => Ok(Mode::Gamma(DEFAULT_GAMMA_LEVELS.to_vec())),
        [mode, list] if mode == "gamma" => Ok(Mode::Gamma(parse_levels(list)?)),
        [mode, path] if mode == "pipeline" => Ok(Mode::Pipeline(path.clone())),
        _ => Err(
            "expected esc, contrast, live FILE, plane FILE, gamma [L1,L2,...] or pipeline FILE"
                .into(),
        ),
    }
}

fn parse_levels(text: &str) -> Result<Vec<u8>> {
    let mut levels = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        let value: u16 = part
            .parse()
            .map_err(|_| format!("bad gray level `{part}`: expected 0..255"))?;
        if value > 255 {
            return Err(format!("gray level {value} is outside 0..=255").into());
        }
        levels.push(value as u8);
    }
    if levels.is_empty() || levels.len() > 8 {
        return Err("expected between 1 and 8 gray levels".into());
    }
    Ok(levels)
}

/// Split the 63 keys into `levels.len()` contiguous, near-equal groups and fill
/// each group with that gray on both wires. Pure: no device access.
fn gamma_frame(levels: &[u8]) -> Result<Frame> {
    if levels.is_empty() || levels.len() > 8 {
        return Err("expected between 1 and 8 gray levels".into());
    }
    let mut frame = vec![[0u8; 3]; 63];
    for (index, &level) in levels.iter().enumerate() {
        let start = index * 63 / levels.len();
        let end = (index + 1) * 63 / levels.len();
        for key in &mut frame[start..end] {
            *key = [level, level, level];
        }
    }
    Ok(frame)
}

fn rounded4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

/// Reference curves for an 8-bit code: normalized linear and pure gamma 2.2.
/// These are predictions for comparison, never measurements.
fn gamma_reference(level: u8) -> (f64, f64) {
    let normalized = f64::from(level) / 255.0;
    (normalized, normalized.powf(2.2))
}

fn read_planes(path: &str) -> Result<(Frame, Frame)> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return Err("oversized or non-file plane input".into());
    }
    let value: Value = serde_json::from_slice(&fs::read(path)?)?;
    parse_planes(&value)
}

fn parse_planes(value: &Value) -> Result<(Frame, Frame)> {
    let object = value
        .as_object()
        .ok_or("plane file must be a JSON object with `upper` and `lower`")?;
    let upper = parse_plane_frame(
        object
            .get("upper")
            .ok_or("plane file is missing `upper`")?,
    )?;
    let lower = parse_plane_frame(
        object
            .get("lower")
            .ok_or("plane file is missing `lower`")?,
    )?;
    Ok((upper, lower))
}

/// A plane is either an array of 63 RGB values, or an object keyed by logical
/// key index (0..=62) with an optional `"default"` colour for the rest.
fn parse_plane_frame(value: &Value) -> Result<Frame> {
    match value {
        Value::Array(items) => {
            if items.len() != 63 {
                return Err("plane array must hold exactly 63 RGB triples".into());
            }
            items.iter().map(parse_rgb).collect()
        }
        Value::Object(map) => {
            let default = match map.get("default") {
                Some(value) => parse_rgb(value)?,
                None => [0, 0, 0],
            };
            let mut frame = vec![default; 63];
            for (key, colour) in map {
                if key == "default" {
                    continue;
                }
                let index: usize = key
                    .parse()
                    .map_err(|_| format!("bad key index `{key}`: expected 0..62"))?;
                if index >= 63 {
                    return Err(format!("key index {index} is outside 0..=62").into());
                }
                frame[index] = parse_rgb(colour)?;
            }
            Ok(frame)
        }
        _ => {
            Err("a plane must be an array of 63 RGB triples or an object keyed by key index".into())
        }
    }
}

fn parse_rgb(value: &Value) -> Result<[u8; 3]> {
    match value {
        Value::Array(items) if items.len() == 3 => {
            let mut rgb = [0u8; 3];
            for (slot, item) in rgb.iter_mut().zip(items) {
                let channel = item
                    .as_u64()
                    .ok_or("RGB channels must be non-negative integers")?;
                if channel > 255 {
                    return Err("RGB channel is outside 0..=255".into());
                }
                *slot = channel as u8;
            }
            Ok(rgb)
        }
        Value::String(text) => {
            let hex = text.strip_prefix('#').unwrap_or(text);
            if hex.len() != 6 || !hex.is_ascii() {
                return Err("colour string must be RGB hex like `ff8000`".into());
            }
            let mut rgb = [0u8; 3];
            for (slot, pair) in rgb.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
                let pair = std::str::from_utf8(pair).map_err(|_| "hex colour must be ASCII")?;
                *slot =
                    u8::from_str_radix(pair, 16).map_err(|_| "hex colour must contain 0-9a-f")?;
            }
            Ok(rgb)
        }
        _ => Err("RGB must be [r,g,b] with 0..=255 channels or a 6-digit hex string".into()),
    }
}

#[cfg(windows)]
fn caps() -> bool {
    use windows::Win32::UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL},
        WindowsAndMessaging::{PeekMessageW, MSG, PM_NOREMOVE},
    };
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0
    }
}

#[cfg(not(windows))]
fn caps() -> bool {
    false
}

fn esc_reports(color: [u8; 3]) -> Result<[Vec<u8>; 2]> {
    let mut part = ColorFrame::stream(vec![color]);
    let top = part.encode(384)?;
    part.row = 1;
    Ok([top, part.encode(384)?])
}

fn read_live(path: &str) -> Result<Frame> {
    let meta = fs::metadata(path)?;
    if !meta.is_file()
        || meta.len() > 4096
        || meta.modified()?.elapsed()? > Duration::from_millis(900)
    {
        return Err("stale or oversized input".into());
    }
    let rgb: Frame = serde_json::from_slice(&fs::read(path)?)?;
    if rgb.len() != 63 {
        return Err("expected 63 RGB triples".into());
    }
    Ok(rgb)
}

fn snapshot(s: &mut AtkSession) -> Result<serde_json::Value> {
    let status = s.read_status();
    let a = s.read_key_light(1)?;
    let b = s.read_key_light(2)?;
    let light = status.light.ok_or("missing light configuration")?;
    if !status.failed_reads.is_empty()
        || light.effect != 2
        || light.colorful
        || light.color.to_u32() != 0xba59ff
        || light.brightness != 18
        || light.speed != 127
        || a.to_u32() != 0xff0000
        || b.to_u32() != 0xff0000
    {
        return Err("current lighting differs from the verified static purple baseline".into());
    }
    Ok(json!({"status":status,"capsIndicator":a,"winIndicator":b}))
}

pub(super) fn run(opt: &Options, args: &[String]) -> Result<()> {
    if !opt.require_real
        || !opt.allow_write
        || opt.simulator
        || opt.mock_only
        || opt.settings_dir.is_some()
        || !cfg!(windows)
    {
        return Err("requires Windows, --require-real and --allow-write".into());
    }
    // Parse and validate every static input before touching the device.
    let mode = parse_mode(args)?;
    let planes = match &mode {
        Mode::Plane(path) => Some(read_planes(path)?),
        _ => None,
    };
    let gamma = match &mode {
        Mode::Gamma(levels) => Some(gamma_frame(levels)?),
        _ => None,
    };
    let state = opt
        .state_file
        .as_ref()
        .ok_or("provide a new --state-file")?;
    let (devs, _) = atk_hid::discovery::discover(&super::load_models(opt));
    let mut candidates = devs.iter().map(|d| &d.candidate).filter(|c| {
        (c.vendor_id, c.product_id, c.usage_page, c.usage) == (0x373b, 0x12a6, 0xff60, 0x61)
            && (
                c.input_report_len,
                c.output_report_len,
                c.feature_report_len,
            ) == (385, 385, 0)
            && c.product.as_deref() == Some("Fuzzy 63 V2")
            && c.manufacturer.as_deref() == Some("Velota")
            && c.path.to_ascii_lowercase().contains("&mi_01#")
    });
    let target = candidates
        .next()
        .ok_or("missing Velota vendor collection")?;
    if candidates.next().is_some() {
        return Err("ambiguous device".into());
    }
    let mut s = super::hardware_session(target, opt)?;
    s.identify()?;
    if s.info().simulated || s.info().firmware.as_deref() != Some("2.20") {
        return Err("unsupported firmware".into());
    }
    s.verify_target()?;
    let baseline = snapshot(&mut s)?;
    let mut out = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(state)?;
    out.write_all(&serde_json::to_vec_pretty(&baseline)?)?;
    out.sync_all()?;
    restore::cancel::install();
    if let Mode::Pipeline(path) = &mode {
        return run_pipeline(&mut s, opt, &baseline, path);
    }
    let start = Instant::now();
    let hold = Duration::from_millis(opt.hold_ms.clamp(100, 5000));
    let mut sent = 0;
    // A partial frame dims the rest of the keyboard until the stream times out.
    // Only the isolated Esc calibration uses partial packets.
    let mut attempted = false;
    let mut samples = Vec::new();
    let mut write_sum_ms = 0.0f64;
    let mut write_count = 0u32;
    let mut write_min_ms = f64::MAX;
    let mut write_max_ms = 0.0f64;
    let test = (|| -> Result<()> {
        while start.elapsed() < hold && !restore::cancel::CANCELLED.load(Ordering::SeqCst) {
            let cap = caps();
            let rgb: Option<Frame> = match &mode {
                Mode::Live(path) => Some(read_live(path)?),
                Mode::Contrast => {
                    let phase =
                        (3 * start.elapsed().as_millis() / hold.as_millis()).min(2) as usize;
                    Some(vec![[[0, 255, 0], [255, 82, 0], [0, 235, 255]][phase]; 63])
                }
                Mode::Esc | Mode::Plane(_) | Mode::Gamma(_) | Mode::Pipeline(_) => None,
            };
            let pair = match &mode {
                Mode::Esc => esc_reports([0, 48, 0])?,
                Mode::Live(_) | Mode::Contrast => {
                    velota_reports(rgb.as_ref().expect("frame built above"), cap)?
                }
                Mode::Plane(_) => {
                    let (upper, lower) = planes.as_ref().expect("planes parsed above");
                    velota_reports_planes(upper, lower, cap)?
                }
                Mode::Gamma(_) => {
                    velota_reports(gamma.as_ref().expect("gamma frame built above"), cap)?
                }
                Mode::Pipeline(_) => unreachable!("pipeline mode returns before the loop"),
            };
            let full = !matches!(mode, Mode::Esc);
            if full || !attempted {
                attempted = true;
                let write_started = Instant::now();
                for packet in &pair {
                    s.write_color_report(packet)?;
                }
                let this_ms = write_started.elapsed().as_secs_f64() * 1000.0;
                write_sum_ms += this_ms;
                write_count += 1;
                write_min_ms = write_min_ms.min(this_ms);
                write_max_ms = write_max_ms.max(this_ms);
                sent += 1;
                let sample = match &mode {
                    Mode::Live(_) | Mode::Contrast => {
                        json!({"ms":start.elapsed().as_millis(),"capsLock":cap,"rgb":rgb})
                    }
                    Mode::Gamma(levels) => {
                        json!({"ms":start.elapsed().as_millis(),"capsLock":cap,"grayLevels":levels})
                    }
                    Mode::Plane(_) => {
                        json!({"ms":start.elapsed().as_millis(),"capsLock":cap,"planePair":true})
                    }
                    Mode::Esc => {
                        let rgb = vec![[0u8, 48, 0]; 63];
                        json!({"ms":start.elapsed().as_millis(),"capsLock":cap,"rgb":rgb})
                    }
                    Mode::Pipeline(_) => unreachable!("pipeline mode returns before the loop"),
                };
                samples.push(sample);
                // Refresh unchanged full frames too: the firmware times them out.
            }
            thread::sleep(Duration::from_millis(65));
        }
        if !attempted {
            return Err("cancelled before first frame".into());
        }
        Ok(())
    })();
    // On 2.20, silence releases the overlay. Sending a "restore colour"
    // would start another overlay and dim the other keys a second time.
    if attempted {
        thread::sleep(Duration::from_millis(1800));
    }
    let after = snapshot(&mut s);
    let same = after.as_ref().is_ok_and(|v| *v == baseline);
    let mut report = json!({"source":args[0],"framesSent":sent,"restore":"firmware-timeout",
        "settingsUnchanged":same,"elapsedMs":start.elapsed().as_millis(),"samples":samples,"writeMsAvg":if write_count>0 {write_sum_ms / write_count as f64} else {0.0},"writeMsMin":if write_count>0 {write_min_ms} else {0.0},"writeMsMax":write_max_ms,"physicalAppearance":"unverified"});
    match &mode {
        Mode::Gamma(levels) => {
            let blocks: Vec<_> = levels
                .iter()
                .enumerate()
                .map(|(index, &level)| {
                    json!({
                        "level": level,
                        "keyStart": index * 63 / levels.len(),
                        "keyEnd": (index + 1) * 63 / levels.len(),
                    })
                })
                .collect();
            let predictions: Vec<_> = levels
                .iter()
                .map(|&level| {
                    let (linear, gamma22) = gamma_reference(level);
                    json!({
                        "level": level,
                        "ifLinear": rounded4(linear),
                        "ifGamma22": rounded4(gamma22),
                    })
                })
                .collect();
            report["grayBlocks"] = json!(blocks);
            report["referenceModel"] = json!({
                "note": "predictions under an assumed response curve; NOT measurements",
                "perLevel": predictions,
            });
        }
        Mode::Plane(_) => {
            report["planeMode"] = json!({
                "firstPass": "upper",
                "secondPass": "lower",
                "note": "same wire layout as velota_reports; which physical plane each pass lights is unverified until observed",
            });
        }
        _ => {}
    }
    println!("{}", report);
    if attempted && !same {
        return Err("settings changed or unavailable".into());
    }
    test
}

// ---------------------------------------------------------------------------
// pipeline: host-side write-cost experiment
// ---------------------------------------------------------------------------

/// One mode's raw measurements. All times are wall-clock milliseconds measured
/// on this machine; nothing here is assumed or synthesised.
#[derive(Default)]
struct ModeStats {
    attempts: usize,
    completed: usize,
    reports_attempted: usize,
    failures: usize,
    first_error: Option<String>,
    /// One value per attempt (a frame, or a batch in burst mode).
    wall_ms: Vec<f64>,
    /// Submission-only cost per attempt, when the transport can report it.
    submit_ms: Vec<f64>,
}

/// Nearest-rank percentile over an ascending slice. Small samples are the
/// norm here, so no interpolation is invented between measured points.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn summary(values: &[f64]) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let average = sorted.iter().sum::<f64>() / sorted.len() as f64;
    json!({
        "avgMs": rounded4(average),
        "minMs": rounded4(sorted[0]),
        "maxMs": rounded4(*sorted.last().expect("non-empty values")),
        "p50Ms": rounded4(percentile(&sorted, 0.50)),
        "p95Ms": rounded4(percentile(&sorted, 0.95)),
    })
}

/// The established path: one report at a time, each waited for before the next.
fn measure_sequential(
    session: &mut AtkSession,
    reports: &[Vec<u8>],
    frames: usize,
    deadline: Instant,
) -> ModeStats {
    let mut stats = ModeStats::default();
    for _ in 0..frames {
        if Instant::now() >= deadline || restore::cancel::CANCELLED.load(Ordering::SeqCst) {
            break;
        }
        stats.attempts += 1;
        let started = Instant::now();
        let mut all_ok = true;
        for report in reports {
            stats.reports_attempted += 1;
            if let Err(error) = session.write_color_report(report) {
                stats.failures += 1;
                all_ok = false;
                stats
                    .first_error
                    .get_or_insert_with(|| error.to_string());
            }
        }
        stats.wall_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        if all_ok {
            stats.completed += 1;
        } else {
            // Stop a failing mode at its first failure rather than measuring a
            // refusal loop; the failure itself is recorded above.
            break;
        }
    }
    stats
}

/// Every report in  is submitted before any completion is awaited.
fn measure_pipelined(
    session: &mut AtkSession,
    reports: &[Vec<u8>],
    batches: usize,
    deadline: Instant,
) -> ModeStats {
    let mut stats = ModeStats::default();
    for _ in 0..batches {
        if Instant::now() >= deadline || restore::cancel::CANCELLED.load(Ordering::SeqCst) {
            break;
        }
        stats.attempts += 1;
        let started = Instant::now();
        match session.write_color_reports_pipelined(reports) {
            Ok(outcome) => {
                stats.reports_attempted += outcome.outcomes.len();
                if let Some(submit_us) = outcome.submit_us {
                    stats.submit_ms.push(submit_us as f64 / 1000.0);
                }
                let mut succeeded = 0usize;
                for outcome in outcome.outcomes {
                    match outcome {
                        Ok(()) => succeeded += 1,
                        Err(error) => {
                            stats.failures += 1;
                            stats
                                .first_error
                                .get_or_insert_with(|| error.to_string());
                        }
                    }
                }
                stats.wall_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                if succeeded == reports.len() {
                    stats.completed += 1;
                } else {
                    break;
                }
            }
            Err(error) => {
                // Refused before anything was submitted (validation, rate
                // limit, identity check). Record it and stop this mode.
                stats.reports_attempted += reports.len();
                stats.failures += reports.len();
                stats
                    .first_error
                    .get_or_insert_with(|| error.to_string());
                stats.wall_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                break;
            }
        }
    }
    stats
}

fn mode_report(stats: &ModeStats, frames_per_batch: usize) -> Value {
    let divisor = frames_per_batch.max(1) as f64;
    let per_frame: Vec<f64> = stats.wall_ms.iter().map(|ms| ms / divisor).collect();
    let per_frame_summary = summary(&per_frame);
    let write_bound_fps = per_frame_summary
        .get("avgMs")
        .and_then(Value::as_f64)
        .filter(|average| *average > 0.0)
        .map(|average| rounded4(1000.0 / average));
    json!({
        "attempts": stats.attempts,
        "completed": stats.completed,
        "reportsAttempted": stats.reports_attempted,
        "failures": stats.failures,
        "firstError": stats.first_error,
        "wallMsPerAttempt": summary(&stats.wall_ms),
        "wallMsPerFrame": per_frame_summary,
        "submitMsPerAttempt": summary(&stats.submit_ms),
        "hostWriteBoundFps": write_bound_fps,
    })
}

fn run_pipeline(
    session: &mut AtkSession,
    opt: &Options,
    baseline: &Value,
    path: &str,
) -> Result<()> {
    let start = Instant::now();
    let hold = Duration::from_millis(opt.hold_ms.clamp(100, 5000));
    // Validate the live frame before sending anything, so a stale file fails
    // without having touched the board. It is sampled once: this experiment
    // measures write cost, not animation.
    let rgb = read_live(path)?;
    let cap = caps();
    let pair = velota_reports(&rgb, cap)?;
    // Bounded so the whole run stays inside the 400 reports/s write gate:
    // 20 frames * (2 + 2 + 2*4) = 240 reports at the worst setting.
    let frames = opt.frames.clamp(1, 20) as usize;
    let burst = opt.burst.clamp(1, 4);
    // Same 250 ms fire-and-forget write timeout the single-report path uses.
    session.set_timeouts(
        Duration::from_millis(opt.timeout_ms),
        Duration::from_millis(250),
    );
    let deadline = start + hold;

    let serial = measure_sequential(session, &pair, frames, deadline);
    let pipelined = measure_pipelined(session, &pair, frames, deadline);
    let mut burst_reports = Vec::with_capacity(pair.len() * burst);
    for _ in 0..burst {
        burst_reports.extend(pair.iter().cloned());
    }
    let burst_stats = measure_pipelined(session, &burst_reports, frames, deadline);

    // Same restore rule as the other modes: silence releases the overlay on
    // 2.20, so wait for the firmware timeout and then verify the stored
    // lighting matches the baseline.
    thread::sleep(Duration::from_millis(1800));
    let after = snapshot(session);
    let same = after.as_ref().is_ok_and(|v| *v == *baseline);
    let report = json!({
        "source": "pipeline",
        "mode": "pipeline",
        "restore": "firmware-timeout",
        "settingsUnchanged": same,
        "elapsedMs": start.elapsed().as_millis(),
        "framesPerMode": frames,
        "burstFrames": burst,
        "inputSampledOnce": true,
        "modes": {
            "serial": mode_report(&serial, 1),
            "pipelined": mode_report(&pipelined, 1),
            "burst": mode_report(&burst_stats, burst),
        },
        "note": "host-side write timings only; frames are sent back to back with no sleep; hostWriteBoundFps is 1000/avg wall ms per frame (excluding colour sampling) and is not a measured panel refresh or a verified device capability",
        "physicalAppearance": "unverified",
    });
    println!("{report}");
    if !same {
        return Err("settings changed or unavailable".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_of(value: [u8; 3]) -> Frame {
        vec![value; 63]
    }

    #[test]
    fn esc_only_changes_one_key_on_two_planes() {
        let packets = esc_reports([1, 2, 3]).unwrap();
        for (row, packet) in packets.iter().enumerate() {
            assert_eq!(&packet[..8], &[32, 1, row as u8, 0, 1, 1, 2, 3]);
            assert!(atk_protocol::velota::valid_stream_report(packet));
        }
    }

    #[test]
    fn modes_parse_and_reject_unknown_shapes() {
        let args = |list: &[&str]| -> Vec<String> {
            list.iter().map(|s| s.to_string()).collect()
        };
        assert_eq!(parse_mode(&args(&["esc"])).unwrap(), Mode::Esc);
        assert_eq!(parse_mode(&args(&["contrast"])).unwrap(), Mode::Contrast);
        assert_eq!(
            parse_mode(&args(&["live", "a.json"])).unwrap(),
            Mode::Live("a.json".into())
        );
        assert_eq!(
            parse_mode(&args(&["plane", "p.json"])).unwrap(),
            Mode::Plane("p.json".into())
        );
        assert_eq!(
            parse_mode(&args(&["gamma"])).unwrap(),
            Mode::Gamma(DEFAULT_GAMMA_LEVELS.to_vec())
        );
        assert_eq!(
            parse_mode(&args(&["gamma", "16,128,255"])).unwrap(),
            Mode::Gamma(vec![16, 128, 255])
        );
        assert!(parse_mode(&args(&[])).is_err());
        assert!(parse_mode(&args(&["plane"])).is_err());
        assert!(parse_mode(&args(&["live", "a", "b"])).is_err());
        assert!(parse_mode(&args(&["gamma", "16,300"])).is_err());
        assert!(parse_mode(&args(&["gamma", "16,,32"])).is_err());
    }

    #[test]
    fn gamma_levels_are_bounded() {
        assert_eq!(parse_levels("16, 32,64").unwrap(), vec![16, 32, 64]);
        assert!(parse_levels("").is_err());
        assert!(parse_levels("-1").is_err());
        assert!(parse_levels("256").is_err());
        assert!(parse_levels("1,2,3,4,5,6,7,8,9").is_err());
    }

    #[test]
    fn gamma_frame_covers_all_63_keys_in_equal_blocks() {
        let levels = [16u8, 32, 64, 128, 192, 255];
        let frame = gamma_frame(&levels).unwrap();
        assert_eq!(frame.len(), 63);
        let mut counts = [0usize; 6];
        for (key, rgb) in frame.iter().enumerate() {
            let block = levels.iter().position(|&l| l == rgb[0]).expect("gray");
            assert_eq!(*rgb, [levels[block]; 3], "key {key} is a neutral gray");
            counts[block] += 1;
        }
        assert_eq!(counts.iter().sum::<usize>(), 63);
        assert!(counts.iter().all(|&n| n >= 10), "each block is a usable patch");
        // Boundary: with 2 levels the first 31 keys are the first level.
        let two = gamma_frame(&[0, 255]).unwrap();
        assert!(two[..31].iter().all(|c| *c == [0, 0, 0]));
        assert!(two[31..].iter().all(|c| *c == [255, 255, 255]));
        assert!(gamma_frame(&[]).is_err());
        assert!(gamma_frame(&[1, 2, 3, 4, 5, 6, 7, 8, 9]).is_err());
    }

    #[test]
    fn reference_curves_are_predictions_not_measurements() {
        let (linear, gamma22) = gamma_reference(255);
        assert!((linear - 1.0).abs() < 1e-9 && (gamma22 - 1.0).abs() < 1e-9);
        let (linear, gamma22) = gamma_reference(128);
        assert!((linear - 0.501_960_8).abs() < 1e-4);
        assert!((gamma22 - 0.219_519_7).abs() < 1e-3);
    }

    #[test]
    fn plane_arrays_and_sparse_objects_are_accepted() {
        let upper: Vec<Value> = (0..63).map(|k| json!([k as u8, 0, 0])).collect();
        let lower: Vec<Value> = (0..63).map(|k| json!([0, k as u8, 0])).collect();
        let (u, l) = parse_planes(&json!({"upper": upper, "lower": lower})).unwrap();
        assert_eq!(u.len(), 63);
        assert_eq!(l.len(), 63);
        assert_eq!(u[28], [28, 0, 0]);
        assert_eq!(l[62], [0, 62, 0]);

        let sparse = json!({
            "upper": {"default": [1, 2, 3], "28": "ff0000", "62": [0, 0, 255]},
            "lower": {"31": "#00ff00"}
        });
        let (u, l) = parse_planes(&sparse).unwrap();
        assert_eq!(u[0], [1, 2, 3]);
        assert_eq!(u[28], [255, 0, 0]);
        assert_eq!(u[62], [0, 0, 255]);
        assert_eq!(l[31], [0, 255, 0]);
        assert!(l
            .iter()
            .enumerate()
            .all(|(key, c)| key == 31 || *c == [0, 0, 0]));

        assert!(parse_planes(&json!({"upper": [], "lower": []})).is_err());
        assert!(parse_planes(&json!({"lower": {}})).is_err());
        assert!(parse_planes(&json!({"upper": {}, "lower": {}})).is_ok());
        assert!(parse_planes(&json!({
            "upper": {"63": [1, 2, 3]}, "lower": {}
        }))
        .is_err());
        assert!(parse_planes(&json!({
            "upper": {"0": [256, 0, 0]}, "lower": {}
        }))
        .is_err());
        assert!(parse_planes(&json!({
            "upper": {"0": [1, 2]}, "lower": {}
        }))
        .is_err());
        assert!(parse_planes(&json!({
            "upper": {"0": "xyz"}, "lower": {}
        }))
        .is_err());
    }

    #[test]
    fn plane_mode_packets_follow_the_plane_frames() {
        let upper = frame_of([10, 0, 0]);
        let lower = frame_of([0, 20, 0]);
        let packets = velota_reports_planes(&upper, &lower, false).unwrap();
        for packet in &packets {
            assert!(atk_protocol::velota::valid_stream_report(packet));
        }
        // Esc is key 0: first pass from `upper`, second pass from `lower`.
        assert_eq!(&packets[0][5..8], &[10, 0, 0]);
        // Second pass for row 0 starts at pixel 14 in packet 0.
        assert_eq!(&packets[0][5 + 14 * 3..5 + 14 * 3 + 3], &[0, 20, 0]);
    }

    #[test]
    fn pipeline_mode_parses_with_a_file() {
        let args = |list: &[&str]| -> Vec<String> {
            list.iter().map(|s| s.to_string()).collect()
        };
        assert_eq!(
            parse_mode(&args(&["pipeline", "live.json"])).unwrap(),
            Mode::Pipeline("live.json".into())
        );
        assert!(parse_mode(&args(&["pipeline"])).is_err());
        assert!(parse_mode(&args(&["pipeline", "a", "b"])).is_err());
    }

    #[test]
    fn percentile_is_nearest_rank_over_measured_points() {
        let values = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(percentile(&values, 0.50), 2.0);
        assert_eq!(percentile(&values, 0.95), 4.0);
        assert_eq!(percentile(&values, 0.0), 1.0);
        assert_eq!(percentile(&values, 1.0), 4.0);
        assert!(percentile(&[], 0.5).is_nan());
    }

    #[test]
    fn summary_keeps_measured_extremes_and_says_nothing_when_empty() {
        let value = summary(&[4.0, 1.0, 3.0, 2.0]);
        assert_eq!(value["avgMs"], json!(2.5));
        assert_eq!(value["minMs"], json!(1.0));
        assert_eq!(value["maxMs"], json!(4.0));
        assert_eq!(value["p50Ms"], json!(2.0));
        assert_eq!(summary(&[]), Value::Null);
    }

    #[test]
    fn burst_report_divides_by_the_frames_in_one_batch() {
        let stats = ModeStats {
            attempts: 1,
            completed: 1,
            reports_attempted: 4,
            failures: 0,
            first_error: None,
            wall_ms: vec![4.0],
            submit_ms: vec![0.5],
        };
        let report = mode_report(&stats, 2);
        assert_eq!(report["wallMsPerFrame"]["avgMs"], json!(2.0));
        assert_eq!(report["hostWriteBoundFps"], json!(500.0));
        assert_eq!(report["submitMsPerAttempt"]["avgMs"], json!(0.5));
        // Serial mode has no separately measured submission cost; it must read
        // as null, not as a fabricated zero.
        let serial = ModeStats {
            wall_ms: vec![2.0],
            ..Default::default()
        };
        assert_eq!(mode_report(&serial, 1)["submitMsPerAttempt"], Value::Null);
    }
}
