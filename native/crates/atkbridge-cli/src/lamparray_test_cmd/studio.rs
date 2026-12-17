//! Explicit lab-only preview relay. Accept only the measured 1024x768
//! Studio canvas at 86% zoom, with all 63 outline markers visible.
//! The writer here is the foreground test process, never razerwdl.
use super::*;
use std::io::Write;
use windows::Win32::{Foundation::POINT, Graphics::Gdi::*};

fn decode(mut pixel: impl FnMut(i32, i32) -> [u8; 3]) -> Result<Vec<[u8; 3]>, String> {
    let mut out = Vec::with_capacity(63);
    for (y, left, span, count) in [
        (370, 296, 416, 14),
        (407, 296, 416, 14),
        (444, 298, 412, 13),
        (481, 298, 412, 13),
        (518, 305, 397, 9),
    ] {
        for i in 0..count {
            let x = left + (i * span + (count - 1) / 2) / (count - 1);
            let green = |[r, g, b]: [u8; 3]| g > 50 && g > r && g > b;
            for side in [-1, 1] {
                if !(10..=15).any(|delta| green(pixel(x + side * delta, y)))
                    || pixel(x + side * 15, y).iter().any(|v| *v > 40)
                {
                    return Err(format!("Studio key border absent at {x},{y}"));
                }
            }
            let c = pixel(x, y);
            if c != pixel(x - 4, y) || c != pixel(x + 4, y) {
                return Err("Studio key covered".into());
            }
            out.push(c);
        }
    }
    Ok(out)
}

fn capture() -> Result<Vec<[u8; 3]>, String> {
    // SAFETY: local DCs and bitmap are released on every exit, and the
    // previous bitmap is put back before deletion. No image is persisted.
    unsafe {
        if GetSystemMetrics(SM_CXSCREEN) != 1024 || GetSystemMetrics(SM_CYSCREEN) != 768 {
            return Err("Studio relay needs the calibrated 1024x768 VM desktop".into());
        }
        let mut title = [0u16; 128];
        let window = GetAncestor(WindowFromPoint(POINT { x: 500, y: 370 }), GA_ROOT);
        let n = GetWindowTextW(window, &mut title);
        if String::from_utf16_lossy(&title[..n as usize]) != "Razer Chroma" {
            return Err("Razer Chroma canvas not visible".into());
        }
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("screen DC unavailable".into());
        }
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, 508, 240);
        if memory.is_invalid() || bitmap.is_invalid() {
            if !memory.is_invalid() {
                let _ = DeleteDC(memory);
            }
            if !bitmap.is_invalid() {
                let _ = DeleteObject(bitmap.into());
            }
            ReleaseDC(None, screen);
            return Err("GDI canvas allocation failed".into());
        }
        let old = SelectObject(memory, bitmap.into());
        let frame = if old.is_invalid() {
            Err("GDI canvas selection failed".into())
        } else {
            BitBlt(memory, 0, 0, 508, 240, Some(screen), 250, 324, SRCCOPY)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    decode(|x, y| {
                        let [r, g, b, _] = GetPixel(memory, x - 250, y - 324).0.to_le_bytes();
                        [r, g, b]
                    })
                })
        };
        if !old.is_invalid() {
            let _ = SelectObject(memory, old);
        }
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        frame
    }
}

pub(crate) fn relay() -> Result<(), String> {
    let target = select_virtual_interface(enumerate_interfaces()?)?;
    let mut client = connect_driver()?;
    let info = client.info().map_err(|e| e.to_string())?;
    if info.topology != TopologyKind::Keyboard63 || info.abi_version != 2 {
        return Err("requires the 63-lamp ABI 2 lab device".into());
    }
    capture()?;
    let focus = FocusWindow::open()?;
    let (_, kind, array) = open_virtual_interface(target, || focus.require_active().map(|_| ()))?;
    if kind != info.topology {
        return Err("topology mismatch".into());
    }
    let ready = Instant::now() + Duration::from_secs(3);
    while !available(&array)? {
        focus.require_active()?;
        if Instant::now() > ready {
            return Err("no foreground control".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let mut prior = client.next_frame().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut count = 0;
    while start.elapsed() < Duration::from_secs(12) {
        focus.require_active()?;
        if !available(&array)? {
            return Err("lost foreground control".into());
        }
        let expected = capture()?;
        if prior.frame_valid && prior.colors() == expected {
            // A still preview may produce no Windows callback. Re-read the
            // actual driver frame, never count it as a new write.
            if count > 0 {
                let now = client.next_frame().map_err(|e| e.to_string())?;
                if now.device_epoch != prior.device_epoch
                    || now.topology_version != prior.topology_version
                    || now.frame_sequence != prior.frame_sequence
                {
                    return Err("foreign frame while holding".into());
                }
                verify_frame_matches(&expected, &now)?;
                focus.require_active()?;
                println!(
                    "{}",
                    serde_json::json!({"source":"studio-hold","ms":start.elapsed().as_millis(),
                    "seq":now.frame_sequence,"epoch":now.device_epoch,"expected":expected,"rgb":now.colors()})
                );
                std::io::stdout().flush().map_err(|e| e.to_string())?;
            }
            std::thread::sleep(Duration::from_millis(120));
            continue;
        }
        let before = Snapshot::read(&mut client)?;
        write_colors_to_lamparray(&array, &expected)?;
        let deadline = Instant::now() + Duration::from_millis(800);
        loop {
            focus.require_active()?;
            let frame = client
                .next_frame_cancellable(None, Some(Duration::from_millis(200)))
                .map_err(|e| e.to_string())?;
            if prior.device_epoch != frame.device_epoch
                || prior.topology_version != frame.topology_version
            {
                return Err("driver changed".into());
            }
            if fresh(
                frame.frame_valid,
                Some((prior.device_epoch, prior.frame_sequence)),
                (frame.device_epoch, frame.frame_sequence),
            ) && verify_frame_matches(&expected, &frame).is_ok()
            {
                let after = Snapshot::read(&mut client)?;
                if before.rejected != after.rejected
                    || !color_callback(&before.diag, &after.diag)
                    || after.committed == before.committed
                {
                    return Err("unverified VHF commit".into());
                }
                println!(
                    "{}",
                    serde_json::json!({"source":"studio-preview","ms":start.elapsed().as_millis(),"seq":frame.frame_sequence,
                    "epoch":frame.device_epoch,"before":before,"after":after,"expected":expected,"rgb":frame.colors()})
                );
                std::io::stdout().flush().map_err(|e| e.to_string())?;
                count += 1;
                prior = frame;
                break;
            }
            if Instant::now() > deadline {
                return Err("no matching fresh Studio frame".into());
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        std::thread::sleep(Duration::from_millis(78));
    }
    if count < 2 {
        return Err("no animation observed".into());
    }
    Ok(())
}

#[test]
fn reject_other_windows_or_missing_keys() {
    assert!(decode(|_, _| [0, 0, 0]).is_err());
    assert!(decode(|_, _| [0, 255, 0]).is_err());
}
