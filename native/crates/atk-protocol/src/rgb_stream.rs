//! The batch colour path: command `0x20`, one report for the whole board.
//!
//! The previous round concluded that ATK had no way to send a frame faster than
//! one report per LED, and built the whole scheduler around that limit. That was
//! wrong, and it was wrong because it generalised from the commands that had been
//! found rather than reading the vendor's own shipping driver.
//!
//! ATK HUB 3.x encodes colour as:
//!
//! ```text
//! byte 0     0x20            command
//! byte 1     mode            0 = whole board, 1 = streaming frame
//! byte 2     row            first matrix row
//! byte 3     col            first matrix column
//! byte 4     count          how many LEDs follow
//! byte 5..   R, G, B        count * 3 bytes, row-major
//! ```
//!
//! A 384-byte report therefore carries 126 LEDs, which is exactly this board's
//! LED count. One report per frame changes the throughput argument completely:
//! at 60 Hz that is 60 reports per second, not 7560.

use crate::ProtocolError;

/// The command byte.
pub const COMMAND_LIGHT_BUFFER: u8 = 0x20;

/// Report size the vendor's driver uses for this command.
///
/// Not yet confirmed against the report descriptor of a FUZZY63 V2: the driver
/// code shows both a 32-byte and a 384-byte report going through the same call,
/// which suggests the descriptor declares the larger one and short frames are
/// zero-padded. [`ReportLengths`] carries the uncertainty instead of hiding it.
pub const VENDOR_REPORT_BYTES: usize = 384;

/// Maximum LEDs the vendor puts in one `0x20` packet.
///
/// ATK HUB 3.2.36 `RGB888_0x20.lightsPerPacket = 125` (useDevice bundle,
/// `getRGBCommands` chunks by this). The 384-byte endpoint mathematically fits
/// 126 (`capacity`), but the shipping driver caps a packet at 125, so a 126-LED
/// board goes out as 125 + 1. We match the vendor rather than gamble that the
/// firmware accepts `count = 126`; an extra report is harmless, a rejected
/// count is not. `capacity` stays the true endpoint room for `encode` validation.
pub const VENDOR_LIGHTS_PER_PACKET: usize = 125;

/// Bytes of header before the first colour triple.
pub const HEADER_BYTES: usize = 5;

/// How many LEDs a report of a given size can carry.
pub const fn capacity(report_bytes: usize) -> usize {
    report_bytes.saturating_sub(HEADER_BYTES) / 3
}

/// Whole-board write.
pub const MODE_BOARD: u8 = 0;
/// Streaming frame.
pub const MODE_STREAM: u8 = 1;

/// What the connected endpoint actually accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportLengths {
    /// `OutputReportByteLength` from the HID caps.
    pub output: usize,
    /// `FeatureReportByteLength`.
    pub feature: usize,
}

impl ReportLengths {
    /// The report size to use for colour frames.
    ///
    /// Prefers the vendor's 384 when the endpoint reports at least that, because
    /// that is what the official driver does and one report per frame is the
    /// whole point. Falls back to whatever the endpoint declares, which still
    /// beats one report per LED.
    pub fn colour_report_bytes(self) -> usize {
        if self.output >= VENDOR_REPORT_BYTES {
            VENDOR_REPORT_BYTES
        } else if self.output > HEADER_BYTES + 3 {
            self.output
        } else {
            VENDOR_REPORT_BYTES
        }
    }

    /// True when a single report can carry `leds` colours.
    pub fn fits_in_one_report(self, leds: usize) -> bool {
        capacity(self.colour_report_bytes()) >= leds
    }
}

/// One colour frame, ready to hand to the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorFrame {
    pub mode: u8,
    pub row: u8,
    pub col: u8,
    /// RGB triples in row-major order.
    pub colors: Vec<[u8; 3]>,
}

impl ColorFrame {
    /// A whole-board frame starting at the origin.
    pub fn board(colors: Vec<[u8; 3]>) -> Self {
        Self {
            mode: MODE_BOARD,
            row: 0,
            col: 0,
            colors,
        }
    }

    /// A streaming frame.
    pub fn stream(colors: Vec<[u8; 3]>) -> Self {
        Self {
            mode: MODE_STREAM,
            ..Self::board(colors)
        }
    }

    /// Encode into a zero-padded report of `report_bytes`.
    ///
    /// Returns an error rather than silently truncating: a frame that does not
    /// fit means the caller has to split it, and quietly dropping the tail would
    /// leave part of the board stale while the log says everything was written.
    pub fn encode(&self, report_bytes: usize) -> Result<Vec<u8>, ProtocolError> {
        let room = capacity(report_bytes);
        if self.colors.len() > room {
            return Err(ProtocolError::FrameTooLarge {
                leds: self.colors.len(),
                capacity: room,
                report_bytes,
            });
        }
        if self.colors.len() > u8::MAX as usize {
            return Err(ProtocolError::FrameTooLarge {
                leds: self.colors.len(),
                capacity: u8::MAX as usize,
                report_bytes,
            });
        }

        let mut bytes = vec![0u8; report_bytes];
        bytes[0] = COMMAND_LIGHT_BUFFER;
        bytes[1] = self.mode;
        bytes[2] = self.row;
        bytes[3] = self.col;
        bytes[4] = self.colors.len() as u8;
        for (index, colour) in self.colors.iter().enumerate() {
            let base = HEADER_BYTES + index * 3;
            bytes[base] = colour[0];
            bytes[base + 1] = colour[1];
            bytes[base + 2] = colour[2];
        }
        Ok(bytes)
    }

    /// Split a board-sized frame into runs that each fit one report.
    ///
    /// Each run is capped at both the endpoint room and the vendor's
    /// `VENDOR_LIGHTS_PER_PACKET` (125), matching ATK HUB's chunking.
    ///
    /// WARNING — the `row`/`col` advance below is LINEAR and is KNOWN-WRONG for
    /// real hardware. Offline Mock WebHID capture of HUB v3.2.36 (see
    /// `_coord/A-hub-capture/static-analysis.md` §0d) proves `col` is the matrix
    /// column index *within a row* (0..14) and `row` is the matrix row (0..9):
    /// the 126th LED lands at row=9 col=0, so HUB's second packet is
    /// `row=9 col=0 count=1`, NOT `col=125`. This linear placeholder is kept only
    /// so mock/test frames still split by count; it MUST be replaced with the
    /// verified matrix topology before any real full-frame write. The WriteGate
    /// keeps continuous real writes disabled until topology is verified.
    pub fn split(&self, report_bytes: usize) -> Vec<ColorFrame> {
        let room = capacity(report_bytes)
            .min(VENDOR_LIGHTS_PER_PACKET)
            .max(1);
        if self.colors.len() <= room {
            return vec![self.clone()];
        }
        self.colors
            .chunks(room)
            .scan(self.col, |next_col, chunk| {
                let frame = ColorFrame {
                    mode: self.mode,
                    row: self.row,
                    col: *next_col,
                    colors: chunk.to_vec(),
                };
                *next_col = next_col.saturating_add(chunk.len() as u8);
                Some(frame)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(count: usize) -> Vec<[u8; 3]> {
        (0..count)
            .map(|index| [index as u8, (index * 2) as u8, (index * 3) as u8])
            .collect()
    }

    #[test]
    fn a_vendor_report_carries_126_leds() {
        assert_eq!(capacity(VENDOR_REPORT_BYTES), 126);
    }

    #[test]
    fn the_header_matches_the_vendor_driver() {
        let frame = ColorFrame::stream(ramp(2));
        let bytes = frame.encode(VENDOR_REPORT_BYTES).expect("two LEDs fit");
        assert_eq!(bytes[0], 0x20, "command");
        assert_eq!(bytes[1], 1, "streaming mode");
        assert_eq!(bytes[2], 0, "row");
        assert_eq!(bytes[3], 0, "col");
        assert_eq!(bytes[4], 2, "count");
        assert_eq!(&bytes[5..11], &[0, 0, 0, 1, 2, 3], "R,G,B per LED");
        assert_eq!(bytes.len(), VENDOR_REPORT_BYTES);
    }

    #[test]
    fn the_tail_is_zero_padded_not_garbage() {
        let report = ColorFrame::board(ramp(1))
            .encode(VENDOR_REPORT_BYTES)
            .unwrap();
        assert!(report[8..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_frame_that_does_not_fit_is_an_error_not_a_truncation() {
        let error = ColorFrame::board(ramp(127))
            .encode(VENDOR_REPORT_BYTES)
            .expect_err("127 LEDs do not fit 126 slots");
        assert!(matches!(
            error,
            ProtocolError::FrameTooLarge { leds: 127, .. }
        ));
    }

    #[test]
    fn exactly_the_capacity_is_accepted() {
        let report = ColorFrame::board(ramp(126))
            .encode(VENDOR_REPORT_BYTES)
            .expect("126 is the documented capacity");
        assert_eq!(report[4], 126);
    }

    #[test]
    fn a_small_endpoint_falls_back_to_its_own_report_size() {
        let lengths = ReportLengths {
            output: 65,
            feature: 0,
        };
        assert_eq!(lengths.colour_report_bytes(), 65);
        assert_eq!(capacity(65), 20, "20 LEDs per report at 65 bytes");
        assert!(!lengths.fits_in_one_report(75));
    }

    #[test]
    fn a_large_endpoint_prefers_the_vendor_report() {
        let lengths = ReportLengths {
            output: 4096,
            feature: 0,
        };
        assert_eq!(lengths.colour_report_bytes(), VENDOR_REPORT_BYTES);
        assert!(lengths.fits_in_one_report(126));
    }

    #[test]
    fn splitting_covers_every_led_exactly_once() {
        let colors = ramp(75);
        let small = ReportLengths {
            output: 65,
            feature: 0,
        };
        let frames = ColorFrame::stream(colors.clone()).split(small.colour_report_bytes());
        assert_eq!(frames.len(), 4, "75 LEDs at 20 per report");
        let rebuilt: Vec<[u8; 3]> = frames.iter().flat_map(|f| f.colors.clone()).collect();
        assert_eq!(rebuilt, colors, "splitting must be lossless and ordered");
        for frame in &frames {
            assert!(frame.encode(65).is_ok(), "every part must fit its report");
        }
    }

    #[test]
    fn the_placeholder_column_advances_linearly_across_runs() {
        // NOTE: this locks the MOCK placeholder's linear col advance only. Real
        // HUB addressing is matrix-based (col = within-row x, 0..14); see the
        // WARNING on `split` and static-analysis.md §0d. Not hardware-verified.
        let colors = ramp(45);
        let frames = ColorFrame::stream(colors).split(65);
        let columns: Vec<u8> = frames.iter().map(|frame| frame.col).collect();
        assert_eq!(
            columns,
            vec![0, 20, 40],
            "placeholder: each run starts where the last ended (linear, mock only)"
        );
    }

    #[test]
    fn a_frame_that_already_fits_is_not_split() {
        let frames = ColorFrame::board(ramp(75)).split(VENDOR_REPORT_BYTES);
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn a_full_board_matches_the_vendor_125_led_packet_cap() {
        // 126 LEDs (2 planes x 63) must go out as 125 + 1, exactly as ATK HUB
        // chunks by lightsPerPacket = 125, not as a single count = 126 report.
        let colors = ramp(126);
        let frames = ColorFrame::stream(colors.clone()).split(VENDOR_REPORT_BYTES);
        assert_eq!(frames.len(), 2, "126 LEDs at the vendor 125 cap");
        assert_eq!(frames[0].colors.len(), 125);
        assert_eq!(frames[1].colors.len(), 1);
        let columns: Vec<u8> = frames.iter().map(|f| f.col).collect();
        // Placeholder linear col (mock only). HUB's real second packet is
        // row=9 col=0 count=1 (126th LED = matrix row 9, col 0), NOT col=125;
        // see static-analysis.md §0d. Topology must replace this before real writes.
        assert_eq!(columns, vec![0, 125], "placeholder linear index; real HUB = row9 col0");
        let rebuilt: Vec<[u8; 3]> = frames.iter().flat_map(|f| f.colors.clone()).collect();
        assert_eq!(rebuilt, colors, "splitting must be lossless and ordered");
        for frame in &frames {
            let bytes = frame.encode(VENDOR_REPORT_BYTES).expect("each part fits");
            assert!(bytes[4] as usize <= VENDOR_LIGHTS_PER_PACKET, "count <= 125");
        }
    }
}
