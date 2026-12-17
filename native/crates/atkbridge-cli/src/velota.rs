//! Bounded colour-only verification. No board settings or special indicator writes.
use super::{restore, AtkSession, Duration, Instant, Options};
use atk_protocol::{rgb_stream::ColorFrame, velota::velota_reports};
use serde_json::json;
use std::{fs, io::Write, sync::atomic::Ordering, thread};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Frame = Vec<[u8; 3]>;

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
    let contrast = matches!(args,[mode] if mode=="contrast");
    let input = match args {
        [mode] if mode == "esc" || mode == "contrast" => None,
        [mode, path] if mode == "live" => Some(path.as_str()),
        _ => return Err("expected esc, contrast or live FILE".into()),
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
            let rgb = match input {
                Some(p) => read_live(p)?,
                None if contrast => {
                    let phase =
                        (3 * start.elapsed().as_millis() / hold.as_millis()).min(2) as usize;
                    vec![[[0, 255, 0], [255, 82, 0], [0, 235, 255]][phase]; 63]
                }
                None => vec![[0, 48, 0]],
            };
            let full = contrast || input.is_some();
            let pair = if full {
                velota_reports(&rgb, cap)?
            } else {
                esc_reports(rgb[0])?
            };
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
                samples.push(json!({"ms":start.elapsed().as_millis(),"capsLock":cap,"rgb":rgb}));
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
    println!(
        "{}",
        json!({"source":args[0],"framesSent":sent,"restore":"firmware-timeout",
        "settingsUnchanged":same,"elapsedMs":start.elapsed().as_millis(),"samples":samples,"writeMsAvg":if write_count>0 {write_sum_ms / write_count as f64} else {0.0},"writeMsMin":if write_count>0 {write_min_ms} else {0.0},"writeMsMax":write_max_ms,"physicalAppearance":"unverified"})
    );
    if attempted && !same {
        return Err("settings changed or unavailable".into());
    }
    test
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn esc_only_changes_one_key_on_two_planes() {
        let packets = esc_reports([1, 2, 3]).unwrap();
        for (row, packet) in packets.iter().enumerate() {
            assert_eq!(&packet[..8], &[32, 1, row as u8, 0, 1, 1, 2, 3]);
            assert!(atk_protocol::velota::valid_stream_report(packet));
        }
    }
}


