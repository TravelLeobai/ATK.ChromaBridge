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
    let mut wire = Vec::with_capacity(140);
    for (start, count) in [(0, 14), (14, 14), (28, 13), (41, 14), (54, 15)] {
        for _ in 0..2 {
            for col in 0..count {
                wire.push(match (start, col) {
                    (28, 0) if caps_lock => [255, 0, 0],
                    (41, 13) | (54, 3..=5) | (54, 7..=9) => [0; 3],
                    (54, 6) => frame[57],
                    (54, 10..=14) => frame[58 + col - 10],
                    _ => frame[start + col],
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
        for slot in [
            95, 109, 113, 114, 115, 117, 118, 119, 128, 129, 130, 132, 133, 134,
        ] {
            assert_eq!(pixels[slot], [0, 0, 0]);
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
