//! The wire format of every report this device exchanges.
//!
//! One module owns the layout so the descriptor builder and the parser cannot
//! drift apart: a descriptor that declares one field order and a parser that
//! reads another produces a device that enumerates and then silently never
//! lights up.

use crate::report_id;
use crate::usage;
use serde::{Deserialize, Serialize};

/// How many lamps one multi-update report can carry (matches Microsoft's
/// `ArduinoHidForWindows` 8-slot `LampMultiUpdateReport` reference).
pub const MULTI_UPDATE_SLOTS: usize = 8;

/// Bytes per lamp inside a multi-update report: id(2) + r + g + b + intensity.
pub const LAMP_ENTRY_BYTES: usize = 6;

/// Report size for the multi-update report, including the report ID.
pub const MULTI_UPDATE_REPORT_BYTES: usize = 1 + 1 + 1 + MULTI_UPDATE_SLOTS * LAMP_ENTRY_BYTES;

/// Levels of overall (colour-independent) intensity this device supports.
///
/// HUTRR84 3.2.5: Red/Green/Blue 255 + IntensityLevelCount 1 is "an RGB lamp
/// that supports 16,777,216 unique colors". Declaring 255 made Windows split
/// overall brightness out of the colour (M3 2026-12-17: #500000 came back as
/// #ff0000), while the device has no separate intensity gain to apply.
pub const INTENSITY_LEVEL_COUNT: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReportError {
    #[error("report is empty")]
    Empty,
    #[error("unknown report id 0x{0:02x}")]
    UnknownReport(u8),
    #[error("report id 0x{id:02x} needs {needed} bytes, got {got}")]
    Truncated { id: u8, needed: usize, got: usize },
    #[error("lamp id {lamp} is outside 0..{count}")]
    LampOutOfRange { lamp: u16, count: u16 },
    #[error("range {start}..={end} is not a valid range over {count} lamps")]
    BadRange { start: u16, end: u16, count: u16 },
    #[error("the report asks for {count} lamps but a report carries {slots}")]
    TooManyLamps { count: usize, slots: usize },
}

/// One colour update as the host sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LampUpdate {
    /// Per-lamp colours, already range-checked against the lamp count.
    pub lamps: Vec<(u16, [u8; 3], u8)>,
    /// True when this report completes a batch and the batch should be applied.
    ///
    /// `LampUpdateFlags` bit 0. A host sending 126 lamps across four reports
    /// sets this only on the last one; applying early would show a torn frame.
    pub complete: bool,
}

/// Query a lamp's attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttributesRequest {
    pub lamp_id: u16,
}

/// A lamp's static attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributesResponse {
    pub lamp_id: u16,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub purposes: u16,
    pub update_latency_us: u32,
    pub input_binding: u16,
}

/// Encode the attributes request report.
pub fn encode_attributes_request(request: AttributesRequest) -> Vec<u8> {
    let mut report = vec![report_id::ATTRIBUTES_REQUEST, 0, 0];
    report[1..3].copy_from_slice(&request.lamp_id.to_le_bytes());
    report
}

/// Decode an attributes request report.
pub fn decode_attributes_request(report: &[u8]) -> Result<AttributesRequest, ReportError> {
    if report.len() < 3 {
        return Err(ReportError::Truncated {
            id: report.first().copied().unwrap_or(0),
            needed: 3,
            got: report.len(),
        });
    }
    Ok(AttributesRequest {
        lamp_id: u16::from_le_bytes([report[1], report[2]]),
    })
}

/// Encode one lamp's attributes response (29 bytes including report ID,
/// matching Microsoft's `LampAttributesResponseReport` reference).
pub fn encode_attributes_response(response: &AttributesResponse) -> Vec<u8> {
    let mut report = vec![0u8; 29];
    report[0] = report_id::ATTRIBUTES_RESPONSE;
    report[1..3].copy_from_slice(&response.lamp_id.to_le_bytes());
    report[3..7].copy_from_slice(&response.x.to_le_bytes());
    report[7..11].copy_from_slice(&response.y.to_le_bytes());
    report[11..15].copy_from_slice(&response.z.to_le_bytes());
    report[15..19].copy_from_slice(&response.update_latency_us.to_le_bytes());
    report[19..23].copy_from_slice(&u32::from(response.purposes).to_le_bytes());
    report[23] = 255; // RedLevelCount
    report[24] = 255; // GreenLevelCount
    report[25] = 255; // BlueLevelCount
    report[26] = INTENSITY_LEVEL_COUNT; // RGB-only: no separate overall brightness levels
    report[27] = 1; // IsProgrammable
    report[28] = response.input_binding as u8;
    report
}

pub fn decode_attributes_response(report: &[u8]) -> Result<AttributesResponse, ReportError> {
    const NEEDED: usize = 29;
    if report.len() < NEEDED {
        return Err(ReportError::Truncated {
            id: report.first().copied().unwrap_or(0),
            needed: NEEDED,
            got: report.len(),
        });
    }
    Ok(AttributesResponse {
        lamp_id: u16::from_le_bytes([report[1], report[2]]),
        x: i32::from_le_bytes([report[3], report[4], report[5], report[6]]),
        y: i32::from_le_bytes([report[7], report[8], report[9], report[10]]),
        z: i32::from_le_bytes([report[11], report[12], report[13], report[14]]),
        update_latency_us: u32::from_le_bytes([report[15], report[16], report[17], report[18]]),
        purposes: u32::from_le_bytes([report[19], report[20], report[21], report[22]]) as u16,
        input_binding: u16::from(report[28]),
    })
}

/// Encode a multi-lamp update (fixed 51-byte 8-slot Microsoft reference layout).
pub fn encode_multi_update(update: &LampUpdate) -> Result<Vec<u8>, ReportError> {
    if update.lamps.len() > MULTI_UPDATE_SLOTS {
        return Err(ReportError::TooManyLamps {
            count: update.lamps.len(),
            slots: MULTI_UPDATE_SLOTS,
        });
    }
    let count = update.lamps.len();
    let mut report = vec![0u8; MULTI_UPDATE_REPORT_BYTES];
    report[0] = report_id::MULTI_UPDATE;
    report[1] = count as u8;
    report[2] = u8::from(update.complete);

    // Fixed 8-slot layout: LampIds[8] at bytes 3..19, interleaved RGBI[8] at 19..51.
    let ids = 3;
    let rgbi = ids + MULTI_UPDATE_SLOTS * 2;
    for (index, (lamp_id, rgb, intensity)) in update.lamps.iter().enumerate() {
        report[ids + index * 2..ids + index * 2 + 2].copy_from_slice(&lamp_id.to_le_bytes());
        let c = rgbi + index * 4;
        report[c] = rgb[0];
        report[c + 1] = rgb[1];
        report[c + 2] = rgb[2];
        report[c + 3] = *intensity;
    }
    Ok(report)
}

/// Parse a multi-update or range-update report.
///
/// `lamp_count` is the device's own count, used to reject out-of-range indices
/// before they reach the frame store. A host that sends lamp 200 to a 63-lamp
/// device is buggy, and silently accepting it would hide the bug.
pub fn decode_update(
    report: &[u8],
    lamp_count: u16,
) -> Result<(LampUpdate, UpdateKind), ReportError> {
    let Some(&id) = report.first() else {
        return Err(ReportError::Empty);
    };
    match id {
        report_id::MULTI_UPDATE => {
            if report.len() < 3 {
                return Err(ReportError::Truncated {
                    id,
                    needed: 3,
                    got: report.len(),
                });
            }
            let count = report[1] as usize;
            let complete = report[2] & 1 != 0;
            if count > MULTI_UPDATE_SLOTS {
                return Err(ReportError::TooManyLamps {
                    count,
                    slots: MULTI_UPDATE_SLOTS,
                });
            }
            if report.len() < MULTI_UPDATE_REPORT_BYTES {
                return Err(ReportError::Truncated {
                    id,
                    needed: MULTI_UPDATE_REPORT_BYTES,
                    got: report.len(),
                });
            }
            let ids = 3;
            let rgbi = ids + MULTI_UPDATE_SLOTS * 2;
            let mut lamps = Vec::with_capacity(count);
            for index in 0..count {
                let lamp_id =
                    u16::from_le_bytes([report[ids + index * 2], report[ids + index * 2 + 1]]);
                if lamp_id >= lamp_count {
                    return Err(ReportError::LampOutOfRange {
                        lamp: lamp_id,
                        count: lamp_count,
                    });
                }
                let c = rgbi + index * 4;
                lamps.push((
                    lamp_id,
                    [report[c], report[c + 1], report[c + 2]],
                    report[c + 3],
                ));
            }
            Ok((LampUpdate { lamps, complete }, UpdateKind::Multi))
        }
        report_id::RANGE_UPDATE => {
            // id + flags + start(2) + end(2) + r + g + b + intensity = 10.
            // The old code required 8 and then read byte 8, which panicked on a
            // buffer that was exactly as long as it claimed to need.
            const NEEDED: usize = 10;
            if report.len() < NEEDED {
                return Err(ReportError::Truncated {
                    id,
                    needed: NEEDED,
                    got: report.len(),
                });
            }
            let complete = report[1] & 1 != 0;
            let start = u16::from_le_bytes([report[2], report[3]]);
            let end = u16::from_le_bytes([report[4], report[5]]);
            let rgb = [report[6], report[7], report[8]];
            let intensity = report[9];
            if start > end || end >= lamp_count {
                return Err(ReportError::BadRange {
                    start,
                    end,
                    count: lamp_count,
                });
            }
            let lamps = (start..=end).map(|lamp| (lamp, rgb, intensity)).collect();
            Ok((LampUpdate { lamps, complete }, UpdateKind::Range))
        }
        other => Err(ReportError::UnknownReport(other)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    Multi,
    Range,
}

/// Encode the control report.
pub fn encode_control(autonomous: bool) -> Vec<u8> {
    vec![report_id::CONTROL, u8::from(autonomous)]
}

/// Decode the control report.
pub fn decode_control(report: &[u8]) -> Result<bool, ReportError> {
    match report.first() {
        None => Err(ReportError::Empty),
        Some(&id) if id != report_id::CONTROL => Err(ReportError::UnknownReport(id)),
        Some(_) => {
            if report.len() < 2 {
                return Err(ReportError::Truncated {
                    id: report_id::CONTROL,
                    needed: 2,
                    got: report.len(),
                });
            }
            Ok(report[1] & 1 != 0)
        }
    }
}

/// Decode the attributes report the device exposes (host side of the handshake).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrayAttributes {
    pub lamp_count: u16,
    pub width_um: u32,
    pub height_um: u32,
    pub depth_um: u32,
    pub array_kind: u8,
    pub min_update_interval_us: u32,
}

pub fn encode_array_attributes(attributes: &ArrayAttributes) -> Vec<u8> {
    let mut report = vec![0u8; 23];
    report[0] = report_id::ATTRIBUTES;
    report[1..3].copy_from_slice(&attributes.lamp_count.to_le_bytes());
    report[3..7].copy_from_slice(&attributes.width_um.to_le_bytes());
    report[7..11].copy_from_slice(&attributes.height_um.to_le_bytes());
    report[11..15].copy_from_slice(&attributes.depth_um.to_le_bytes());
    report[15..19].copy_from_slice(&u32::from(attributes.array_kind).to_le_bytes());
    report[19..23].copy_from_slice(&attributes.min_update_interval_us.to_le_bytes());
    report
}

pub fn decode_array_attributes(report: &[u8]) -> Result<ArrayAttributes, ReportError> {
    const NEEDED: usize = 23;
    if report.len() < NEEDED {
        return Err(ReportError::Truncated {
            id: report.first().copied().unwrap_or(0),
            needed: NEEDED,
            got: report.len(),
        });
    }
    Ok(ArrayAttributes {
        lamp_count: u16::from_le_bytes([report[1], report[2]]),
        width_um: u32::from_le_bytes([report[3], report[4], report[5], report[6]]),
        height_um: u32::from_le_bytes([report[7], report[8], report[9], report[10]]),
        depth_um: u32::from_le_bytes([report[11], report[12], report[13], report[14]]),
        array_kind: u32::from_le_bytes([report[15], report[16], report[17], report[18]]) as u8,
        min_update_interval_us: u32::from_le_bytes([
            report[19], report[20], report[21], report[22],
        ]),
    })
}

/// Usage IDs this module's wire format relies on, re-exported so the descriptor
/// builder cannot invent its own numbering.
pub const USAGES: &[u16] = &[
    usage::LAMP_ARRAY_ATTRIBUTES_REPORT,
    usage::LAMP_COUNT,
    usage::BOUNDING_BOX_WIDTH,
    usage::BOUNDING_BOX_HEIGHT,
    usage::BOUNDING_BOX_DEPTH,
    usage::LAMP_ARRAY_KIND,
    usage::MIN_UPDATE_INTERVAL,
    usage::LAMP_ATTRIBUTES_REQUEST_REPORT,
    usage::LAMP_ID,
    usage::LAMP_ATTRIBUTES_RESPONSE_REPORT,
    usage::POSITION_X,
    usage::POSITION_Y,
    usage::POSITION_Z,
    usage::LAMP_PURPOSES,
    usage::UPDATE_LATENCY,
    usage::LAMP_MULTI_UPDATE_REPORT,
    usage::RED_UPDATE_CHANNEL,
    usage::GREEN_UPDATE_CHANNEL,
    usage::BLUE_UPDATE_CHANNEL,
    usage::INTENSITY_UPDATE_CHANNEL,
    usage::LAMP_UPDATE_FLAGS,
    usage::LAMP_RANGE_UPDATE_REPORT,
    usage::LAMP_ID_START,
    usage::LAMP_ID_END,
    usage::LAMP_ARRAY_CONTROL_REPORT,
    usage::AUTONOMOUS_MODE,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multi_update_round_trips() {
        let update = LampUpdate {
            lamps: vec![(0, [255, 0, 0], 255), (5, [0, 128, 255], 200)],
            complete: true,
        };
        let report = encode_multi_update(&update).unwrap();
        assert_eq!(report.len(), MULTI_UPDATE_REPORT_BYTES);
        assert_eq!(report[0], report_id::MULTI_UPDATE);
        assert_eq!(report[1], 2, "count");
        assert_eq!(report[2], 1, "complete");
        // Fixed 8-slot layout: 8 LampIds (bytes 3..19), then interleaved RGBI[8] (19..51).
        assert_eq!(&report[3..7], &[0, 0, 5, 0], "lamp ids, 16-bit each");
        assert_eq!(&report[19..23], &[255, 0, 0, 255], "slot 0 RGBI");
        assert_eq!(&report[23..27], &[0, 128, 255, 200], "slot 1 RGBI");
        let (decoded, kind) = decode_update(&report, 63).unwrap();
        assert_eq!(kind, UpdateKind::Multi);
        assert_eq!(decoded, update);
    }

    #[test]
    fn the_complete_flag_is_only_bit_zero() {
        let update = LampUpdate {
            lamps: vec![(1, [1, 2, 3], 255)],
            complete: false,
        };
        let report = encode_multi_update(&update).unwrap();
        assert_eq!(report[2], 0);
        let (decoded, _) = decode_update(&report, 63).unwrap();
        assert!(!decoded.complete);
    }

    #[test]
    fn a_truncated_multi_update_is_rejected_with_the_sizes() {
        let update = LampUpdate {
            lamps: vec![(0, [1, 2, 3], 255), (1, [4, 5, 6], 255)],
            complete: true,
        };
        let mut report = encode_multi_update(&update).unwrap();
        report.truncate(report.len() - 3);
        let error = decode_update(&report, 63).expect_err("the tail is missing");
        assert!(
            matches!(error, ReportError::Truncated { needed: 51, .. }),
            "{error:?}"
        );
    }

    #[test]
    fn an_out_of_range_lamp_is_rejected_rather_than_clamped() {
        let update = LampUpdate {
            lamps: vec![(200, [1, 2, 3], 255)],
            complete: true,
        };
        let report = encode_multi_update(&update).unwrap();
        let error = decode_update(&report, 63).expect_err("200 is not a lamp");
        assert!(matches!(
            error,
            ReportError::LampOutOfRange {
                lamp: 200,
                count: 63
            }
        ));
    }

    #[test]
    fn a_range_update_expands_to_every_lamp_in_the_range() {
        // id, flags, start, end, r, g, b, intensity
        let mut report = vec![report_id::RANGE_UPDATE, 0x01, 0, 0, 3, 0, 10, 20, 30, 200];
        report[2..4].copy_from_slice(&2u16.to_le_bytes());
        report[4..6].copy_from_slice(&4u16.to_le_bytes());
        let (update, kind) = decode_update(&report, 63).unwrap();
        assert_eq!(kind, UpdateKind::Range);
        assert_eq!(update.lamps.len(), 3);
        assert_eq!(update.lamps[0].0, 2);
        assert_eq!(update.lamps[2].0, 4);
        assert!(update.complete);
        assert!(update.lamps.iter().all(|(_, rgb, _)| rgb == &[10, 20, 30]));
        assert!(
            update
                .lamps
                .iter()
                .all(|(_, _, intensity)| *intensity == 200),
            "the intensity byte is carried, not dropped"
        );
    }

    #[test]
    fn an_inverted_range_is_rejected() {
        let mut report = vec![report_id::RANGE_UPDATE, 0, 5, 0, 2, 0, 1, 2, 3, 255];
        report[2..4].copy_from_slice(&5u16.to_le_bytes());
        report[4..6].copy_from_slice(&2u16.to_le_bytes());
        let error = decode_update(&report, 63).expect_err("5..=2 is backwards");
        assert!(matches!(
            error,
            ReportError::BadRange {
                start: 5,
                end: 2,
                ..
            }
        ));
    }

    #[test]
    fn an_unknown_report_id_names_the_byte() {
        let error = decode_update(&[0x99, 0, 0], 63).expect_err("not a report we know");
        assert!(matches!(error, ReportError::UnknownReport(0x99)));
    }

    #[test]
    fn an_empty_report_is_an_error_not_a_panic() {
        assert_eq!(decode_update(&[], 63).unwrap_err(), ReportError::Empty);
        assert_eq!(decode_control(&[]).unwrap_err(), ReportError::Empty);
    }

    #[test]
    fn the_control_report_carries_autonomous_mode() {
        assert!(decode_control(&encode_control(true)).unwrap());
        assert!(!decode_control(&encode_control(false)).unwrap());
        assert!(matches!(
            decode_control(&[report_id::CONTROL]).unwrap_err(),
            ReportError::Truncated { .. }
        ));
    }

    #[test]
    fn attributes_declare_rgb_only_lamp_with_single_intensity_level() {
        // HUTRR84 3.2.5: 255/255/255 channels with IntensityLevelCount 1 is the
        // "RGB lamp that supports 16,777,216 unique colors" - no separate overall
        // brightness control. Declaring 255 made Windows split overall brightness
        // out of the colour (M3 2026-12-17: #500000 came back as #ff0000).
        let response = AttributesResponse {
            lamp_id: 0,
            x: 0,
            y: 0,
            z: 0,
            purposes: crate::purpose::KEY_BACKLIGHT,
            update_latency_us: 4000,
            input_binding: 0,
        };
        let report = encode_attributes_response(&response);
        assert_eq!([report[23], report[24], report[25]], [255, 255, 255]);
        assert_eq!(
            report[26], 1,
            "IntensityLevelCount must be 1 for an RGB-only lamp"
        );
        assert_eq!(report[27], 1);
    }

    #[test]
    fn attributes_round_trip_including_both_ends_of_the_range() {
        let response = AttributesResponse {
            lamp_id: 62,
            x: -5,
            y: 130_000,
            z: 0,
            purposes: crate::purpose::KEY_BACKLIGHT,
            update_latency_us: 4_000,
            input_binding: 0x04,
        };
        let decoded = decode_attributes_response(&encode_attributes_response(&response)).unwrap();
        assert_eq!(decoded, response);
    }

    #[test]
    fn array_attributes_round_trip() {
        let attributes = ArrayAttributes {
            lamp_count: 126,
            width_um: 315_000,
            height_um: 130_000,
            depth_um: 20_000,
            array_kind: crate::kind::KEYBOARD,
            min_update_interval_us: 33_333,
        };
        let decoded = decode_array_attributes(&encode_array_attributes(&attributes)).unwrap();
        assert_eq!(decoded, attributes);
    }

    #[test]
    fn a_multi_update_cannot_carry_more_lamps_than_a_report_holds() {
        let update = LampUpdate {
            lamps: vec![(0, [0, 0, 0], 0); MULTI_UPDATE_SLOTS + 1],
            complete: true,
        };
        assert!(matches!(
            encode_multi_update(&update).unwrap_err(),
            ReportError::TooManyLamps { .. }
        ));
    }

    #[test]
    fn the_report_size_matches_the_slot_count() {
        let full = LampUpdate {
            lamps: vec![(0, [0, 0, 0], 255); MULTI_UPDATE_SLOTS],
            complete: true,
        };
        let report = encode_multi_update(&full).unwrap();
        assert_eq!(report.len(), MULTI_UPDATE_REPORT_BYTES);
        assert_eq!(MULTI_UPDATE_REPORT_BYTES, 3 + 8 * 6);
    }
}
