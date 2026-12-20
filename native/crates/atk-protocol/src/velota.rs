//! Velota FUZZY63 V2, HUB 3.2.36. Each key row is followed by
//! its second plane. The 63-lamp VHF layout lacks the extra Delete
//! position and the six blank positions either side of Space.
use crate::rgb_stream::{ColorFrame, VENDOR_REPORT_BYTES};

pub fn valid_stream_report(data: &[u8]) -> bool {
    data.len() == VENDOR_REPORT_BYTES
        && matches!(
            &data[..5],
            [32, 1, 0, 0, 125] | [32, 1, 9, 0, 15] | [32, 1, 0, 0, 1] | [32, 1, 1, 0, 1]
        )
        && data[5 + usize::from(data[4]) * 3..].iter().all(|&v| v == 0)
}

pub fn velota_reports(frame: &[[u8; 3]], caps_lock: bool) -> Result<[Vec<u8>; 2], &'static str> {
    if frame.len() != 63 {
        return Err("expected exactly 63 logical keys");
    }
    velota_reports_planes(frame, frame, caps_lock)
}

/// Diagnostic variant of [`velota_reports`]: the two colour passes over every
/// key row are taken from different logical frames.
///
/// The wire layout is byte-for-byte the same as `velota_reports`. `upper`
/// fills the pass that `velota_reports` fills first (`2i` within a row pair),
/// `lower` fills the pass it fills second (`2i + 1`). Which physical LED plane
/// each pass lights is NOT asserted here — that is exactly what the
/// `velota-test plane` calibration is meant to observe. The Caps Lock override
/// on logical key 28 and the blank/indicator positions behave as before and
/// apply to both passes.
pub fn velota_reports_planes(
    upper: &[[u8; 3]],
    lower: &[[u8; 3]],
    caps_lock: bool,
) -> Result<[Vec<u8>; 2], &'static str> {
    if upper.len() != 63 || lower.len() != 63 {
        return Err("expected exactly 63 logical keys per plane");
    }
    let mut wire = Vec::with_capacity(140);
    for (start, count) in [(0, 14), (14, 14), (28, 13), (41, 14), (54, 15)] {
        for plane in [upper, lower] {
            for col in 0..count {
                wire.push(match (start, col) {
                    (28, 0) if caps_lock => [255, 0, 0],
                    (41, 13) => plane[53],
                    (54, 3..=9) => plane[57],
                    (54, 10..=14) => plane[58 + col - 10],
                    _ => plane[start + col],
                });
            }
        }
    }
    let tail = wire.split_off(125);
    let first = ColorFrame::stream(wire);
    let mut last = ColorFrame::stream(tail);
    last.row = 9;
    let encode = |part: ColorFrame| {
        part.encode(VENDOR_REPORT_BYTES)
            .map_err(|_| "bad Velota report")
    };
    Ok([encode(first)?, encode(last)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(parts: &[Vec<u8>; 2]) -> Vec<[u8; 3]> {
        let mut out = Vec::new();
        for p in parts {
            assert_eq!(p.len(), VENDOR_REPORT_BYTES);
            let end = 5 + usize::from(p[4]) * 3;
            assert!(p[end..].iter().all(|&v| v == 0));
            out.extend(p[5..end].chunks_exact(3).map(|c| [c[0], c[1], c[2]]));
        }
        out
    }

    #[test]
    fn same_planes_reproduce_velota_reports_exactly() {
        let frame: Vec<_> = (0..63u8).map(|k| [k, k.wrapping_mul(3), 255 - k]).collect();
        for caps_lock in [false, true] {
            assert_eq!(
                velota_reports_planes(&frame, &frame, caps_lock).unwrap(),
                velota_reports(&frame, caps_lock).unwrap()
            );
        }
    }

    #[test]
    fn each_plane_supplies_its_own_pass_for_every_key() {
        let upper: Vec<_> = (0..63u8).map(|k| [k, 0, 0]).collect();
        let lower: Vec<_> = (0..63u8).map(|k| [0, k, 0]).collect();
        let parts = velota_reports_planes(&upper, &lower, false).unwrap();
        assert_eq!(&parts[0][..5], &[32, 1, 0, 0, 125]);
        assert_eq!(&parts[1][..5], &[32, 1, 9, 0, 15]);
        let px = pixels(&parts);
        assert_eq!(px.len(), 140);

        // Every logical key appears in the upper pass and lower pass; filler
        // LEDs under row 3 (41,13) and the spacebar (54,3..=9) mirror key 53 and 57.
        let mut seen_upper = [0u8; 63];
        let mut seen_lower = [0u8; 63];
        for p in &px {
            if *p == [0, 0, 0] {
                continue;
            }
            if p[0] != 0 && p[1] == 0 && p[2] == 0 {
                seen_upper[p[0] as usize] += 1;
            } else if p[0] == 0 && p[1] != 0 && p[2] == 0 {
                seen_lower[p[1] as usize] += 1;
            } else {
                panic!("unexpected mixed pixel {p:?}");
            }
        }
        assert!(seen_upper[1..].iter().enumerate().all(|(i, &n)| match i + 1 {
            53 => n == 2,
            57 => n == 7,
            _ => n == 1,
        }));
        assert!(seen_lower[1..].iter().enumerate().all(|(i, &n)| match i + 1 {
            53 => n == 2,
            57 => n == 7,
            _ => n == 1,
        }));

        // Pinning the layout at row boundaries and remapped/mirrored keys.
        for (slot, colour) in [
            (0, [0, 0, 0]),
            (13, [13, 0, 0]),
            (14, [0, 0, 0]),
            (27, [0, 13, 0]),
            (28, [14, 0, 0]),
            (41, [27, 0, 0]),
            (42, [0, 14, 0]),
            (55, [0, 27, 0]),
            (56, [28, 0, 0]),
            (68, [40, 0, 0]),
            (69, [0, 28, 0]),
            (81, [0, 40, 0]),
            (82, [41, 0, 0]),
            (95, [53, 0, 0]),
            (96, [0, 41, 0]),
            (109, [0, 53, 0]),
            (110, [54, 0, 0]),
            (111, [55, 0, 0]),
            (112, [56, 0, 0]),
            (113, [57, 0, 0]),
            (114, [57, 0, 0]),
            (115, [57, 0, 0]),
            (116, [57, 0, 0]),
            (117, [57, 0, 0]),
            (118, [57, 0, 0]),
            (119, [57, 0, 0]),
            (120, [58, 0, 0]),
            (124, [62, 0, 0]),
            (125, [0, 54, 0]),
            (128, [0, 57, 0]),
            (129, [0, 57, 0]),
            (130, [0, 57, 0]),
            (131, [0, 57, 0]),
            (132, [0, 57, 0]),
            (133, [0, 57, 0]),
            (134, [0, 57, 0]),
            (135, [0, 58, 0]),
            (139, [0, 62, 0]),
        ] {
            assert_eq!(px[slot], colour, "slot {slot}");
        }
    }

    #[test]
    fn caps_lock_override_is_red_on_both_planes_only() {
        let upper: Vec<_> = (0..63u8).map(|k| [k, 1, 2]).collect();
        let lower: Vec<_> = (0..63u8).map(|k| [3, k, 4]).collect();
        let off = pixels(&velota_reports_planes(&upper, &lower, false).unwrap());
        let on = pixels(&velota_reports_planes(&upper, &lower, true).unwrap());
        assert_eq!(off.len(), 140);
        assert_eq!(on.len(), 140);
        for (slot, (a, b)) in off.iter().zip(&on).enumerate() {
            if slot == 56 || slot == 69 {
                assert_eq!(*b, [255, 0, 0], "caps slot {slot}");
            } else {
                assert_eq!(a, b, "caps changed slot {slot}");
            }
        }
    }

    #[test]
    fn plane_frames_must_each_hold_63_keys() {
        let full = vec![[1u8, 2, 3]; 63];
        assert!(velota_reports_planes(&full[..62], &full, false).is_err());
        assert!(velota_reports_planes(&full, &full[..62], false).is_err());
        assert!(velota_reports_planes(&full, &full, false).is_ok());
    }

    #[test]
    fn rows_planes_indicators_and_padding() {
        let frame: Vec<_> = (0..63u8).map(|k| [k, 2, 3]).collect();
        let parts = velota_reports(&frame, false).unwrap();
        assert_eq!(&parts[0][..5], &[32, 1, 0, 0, 125]);
        assert_eq!(&parts[1][..5], &[32, 1, 9, 0, 15]);
        let mut pixels = Vec::new();
        for p in &parts {
            assert_eq!(p.len(), 384);
            let end = 5 + usize::from(p[4]) * 3;
            assert!(p[end..].iter().all(|&v| v == 0));
            pixels.extend(p[5..end].chunks_exact(3));
        }
        assert_eq!(pixels.len(), 140);
        for (slot, k) in [
            (0, 0),
            (14, 0),
            (28, 14),
            (42, 14),
            (56, 28),
            (69, 28),
            (82, 41),
            (96, 41),
            (110, 54),
            (116, 57),
            (125, 54),
            (139, 62),
        ] {
            assert_eq!(pixels[slot], frame[k]);
        }
        for slot in [95, 109] {
            assert_eq!(pixels[slot], frame[53]);
        }
        for slot in [
            113, 114, 115, 117, 118, 119, 128, 129, 130, 132, 133, 134,
        ] {
            assert_eq!(pixels[slot], frame[57]);
        }
        let on = velota_reports(&frame, true).unwrap();
        for (i, (a, b)) in parts[0][5..380]
            .chunks_exact(3)
            .zip(on[0][5..380].chunks_exact(3))
            .enumerate()
        {
            if i == 56 || i == 69 {
                assert_eq!(b, [255, 0, 0])
            } else {
                assert_eq!(a, b)
            }
        }
        assert_eq!(on[1], parts[1]);
        assert_eq!(velota_reports(&frame, false).unwrap(), parts);
        assert!(velota_reports(&frame[..62], false).is_err());
        assert!(velota_reports(&[[0; 3]; 64], false).is_err());
    }
}
