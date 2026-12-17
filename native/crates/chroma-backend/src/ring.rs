//! Read the Chroma keyboard ring and describe every slot in it.
//!
//! This module exists because the bridge was, for one round, reading raw words
//! out of the shared memory and presenting them as colours. They are not
//! colours: the colour fields are obfuscated per record, and the ring's current
//! frame is chosen by the header, not by record 0. Before any of that data is
//! allowed to drive a keyboard, the structure has to be inspectable — that is
//! what this dump is for.
//!
//! Nothing here writes, and nothing here guesses: it reports what the bytes say
//! and states plainly which interpretation is still unproven.

use crate::shm::{Probe, SectionDump, ShmError, SlotDump};
use crate::RazerMatrix;

/// Bytes between the start of one record and the next.
pub const STRIDE: usize = 0xB98;
/// Records in the ring.
pub const DEPTH: usize = 10;
/// First record, measured from the start of the mapping.
pub const RECORD0: usize = 8;
/// Header word holding the slot the client will write next.
pub const HEAD: usize = 0x00;
pub const EFFECT: usize = 0x04;
pub const STATIC_COLOR: usize = 0x48;
pub const GRID: usize = 0x4C;
pub const TICK: usize = 0xB90;
pub const ROWS: usize = 6;
pub const COLS: usize = 22;

/// Where the newest complete record is, given the header's head pointer.
///
/// `head` is the slot a client writes *next*, so the newest finished record is
/// the one behind it. The previous implementation scanned for the largest tick,
/// which happens to agree when ticks only move forward — but it is not what the
/// header says, and it silently reads a stale frame if a slot is ever rewound.
pub fn live_slot(head: u32) -> usize {
    ((head as usize) + DEPTH - 1) % DEPTH
}

/// The 512-byte keystream that Chroma XORs into the colour fields.
///
/// Deliberately not embedded. The one public copy of it lives in a GPL-3.0
/// project, and folding that table into an MIT codebase would relicense this
/// program. Supply it at runtime instead:
///
/// ```text
/// set ATK_CHROMA_KEYSTREAM=C:\path\to\keystream.bin
/// ```
///
/// Until a table is supplied, colour fields are reported as obfuscated rather
/// than decoded, so nothing downstream can mistake ciphertext for a colour.
pub const KEYSTREAM_LEN: usize = 512;
pub const KEYSTREAM_ENV: &str = "ATK_CHROMA_KEYSTREAM";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColourEncoding {
    /// Colour fields are XOR-obfuscated; no keystream was supplied.
    Obfuscated,
    /// A keystream is loaded and colour fields decode to real values.
    Decoded,
}

/// A factor that turns raw colour words into live colour words.
pub struct Decoder {
    keystream: Option<[u8; KEYSTREAM_LEN]>,
}

impl Decoder {
    pub fn from_environment() -> Self {
        match std::env::var(KEYSTREAM_ENV) {
            Ok(path) => Self::from_path(std::path::Path::new(&path)),
            Err(_) => Self { keystream: None },
        }
    }

    pub fn from_path(path: &std::path::Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "cannot read the Chroma keystream");
                return Self { keystream: None };
            }
        };
        match <[u8; KEYSTREAM_LEN]>::try_from(bytes.as_slice()) {
            Ok(table) => Self {
                keystream: Some(table),
            },
            Err(_) => {
                tracing::warn!(
                    len = bytes.len(),
                    "the keystream must be exactly {KEYSTREAM_LEN} bytes"
                );
                Self { keystream: None }
            }
        }
    }

    pub fn encoding(&self) -> ColourEncoding {
        if self.keystream.is_some() {
            ColourEncoding::Decoded
        } else {
            ColourEncoding::Obfuscated
        }
    }

    pub fn is_decoded(&self) -> bool {
        self.keystream.is_some()
    }

    /// Phase into the keystream for a record carrying `tick`.
    ///
    /// `tick` is the millisecond clock at the moment of the write, so the key
    /// rotates with time. Clamped so the third channel offset stays inside the
    /// table.
    pub fn phase(tick: u64) -> usize {
        let phase = (tick & 0x7F) as usize;
        if KEYSTREAM_LEN - phase < 4 * 0x81 {
            phase.saturating_sub(3)
        } else {
            phase
        }
    }

    /// Decode one packed colour word (`0x00BBGGRR`) for a record with `tick`.
    ///
    /// Returns the raw word unchanged when no keystream is loaded: guessing here
    /// would put invented colours on a real keyboard.
    pub fn decode_word(&self, raw: u32, tick: u64) -> u32 {
        let Some(table) = self.keystream.as_ref() else {
            return raw;
        };
        let phase = Self::phase(tick);
        let mut bytes = raw.to_le_bytes();
        for (channel, byte) in bytes.iter_mut().enumerate() {
            let index = phase + channel * 0x81;
            if index < KEYSTREAM_LEN {
                *byte ^= table[index];
            }
        }
        u32::from_le_bytes(bytes)
    }

    /// Decode a whole grid.
    pub fn decode_grid(&self, grid: &[u32], tick: u64) -> Vec<u32> {
        grid.iter()
            .map(|word| self.decode_word(*word, tick))
            .collect()
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::from_environment()
    }
}

/// Read the header and every record without deciding what the colours mean.
pub fn dump_section_bounds(bytes: &[u8]) -> SectionDump {
    let head = read_u32(bytes, HEAD);
    let mut slots = Vec::new();
    for index in 0..DEPTH {
        let base = RECORD0 + index * STRIDE;
        if base + STRIDE > bytes.len() {
            break;
        }
        let grid: Vec<u32> = (0..ROWS * COLS)
            .map(|cell| read_u32(bytes, base + GRID + cell * 4))
            .collect();
        slots.push(SlotDump {
            index,
            tick: read_u64(bytes, base + TICK),
            effect: read_u32(bytes, base + EFFECT),
            static_color: read_u32(bytes, base + STATIC_COLOR),
            grid,
        });
    }
    SectionDump {
        size: bytes.len(),
        head,
        live_slot: live_slot(head),
        slots,
    }
}

/// Decode the newest record, stating which encoding was used.
///
/// Returns the matrix, the probe, and the encoding — the caller has to look at
/// the encoding before treating the colours as real, which is the point.
pub fn read_keyboard_checked(
    bytes: &[u8],
    section_name: &str,
    decoder: &Decoder,
) -> Result<(RazerMatrix, Probe, ColourEncoding), ShmError> {
    // The same structural checks the diagnostics path runs: exact layout
    // size, plausible ticks, and a header that points at the newest record.
    // A ring that fails any of them yields no colours at all.
    let selected = crate::shm::select_live_record(bytes)?;
    let base = selected.base;
    let tick = selected.tick;
    let grid: Vec<u32> = (0..ROWS * COLS)
        .map(|cell| read_u32(bytes, base + GRID + cell * 4))
        .collect();
    let colours = decoder.decode_grid(&grid, tick);
    // Only a decoded grid can be checked against the documented packing: raw
    // (obfuscated) words are ciphertext and may legitimately have any high
    // byte. With a keystream loaded, a non-zero top byte means the table or the
    // layout is wrong, so refuse the frame rather than paint a wrong colour.
    if decoder.is_decoded() {
        if let Some((index, word)) = colours
            .iter()
            .enumerate()
            .find(|(_, word)| (**word & 0xFF00_0000) != 0)
        {
            return Err(ShmError::InvalidColour {
                row: index / COLS,
                col: index % COLS,
                value: *word,
            });
        }
    }
    let mut matrix = RazerMatrix::new(ROWS, COLS);
    for (index, word) in colours.iter().enumerate() {
        matrix.set(index / COLS, index % COLS, *word);
    }

    Ok((
        matrix,
        Probe {
            section_name: section_name.to_string(),
            section_size: bytes.len(),
            live_records: (0..DEPTH)
                .filter(|index| read_u64(bytes, RECORD0 + index * STRIDE + TICK) != 0)
                .count(),
            newest_tick: tick,
            layout: crate::shm::LAYOUT_ID.to_string(),
            head: selected.head,
            fingerprint: selected.fingerprint,
        },
        decoder.encoding(),
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
        .unwrap_or(0)
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    bytes
        .get(offset..offset + 8)
        .map(|slice| {
            u64::from_le_bytes([
                slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
            ])
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_record_sits_behind_the_head() {
        assert_eq!(live_slot(0), 9, "head 0 means slot 9 was written last");
        assert_eq!(live_slot(1), 0);
        assert_eq!(live_slot(4), 3);
        assert_eq!(live_slot(10), 9);
    }

    #[test]
    fn the_phase_stays_inside_the_table() {
        for tick in 0..1_000_000u64 {
            let phase = Decoder::phase(tick);
            assert!(phase + 3 * 0x81 < KEYSTREAM_LEN, "tick {tick} -> {phase}");
        }
    }

    #[test]
    fn without_a_keystream_words_are_returned_untouched_and_marked_obfuscated() {
        let decoder = Decoder { keystream: None };
        assert_eq!(decoder.encoding(), ColourEncoding::Obfuscated);
        assert_eq!(decoder.decode_word(0x0247c6, 12345), 0x0247c6);
    }

    #[test]
    fn decoding_is_reversible_with_the_same_table() {
        let mut table = [0u8; KEYSTREAM_LEN];
        for (index, byte) in table.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let decoder = Decoder {
            keystream: Some(table),
        };
        let raw = 0x00BB_1234; // a packed ARGB-ish word, arbitrary but non-zero
        let tick = 0x1234;
        let decoded = decoder.decode_word(raw, tick);
        assert_ne!(decoded, raw, "a non-zero table must change the word");
        // XOR is its own inverse.
        assert_eq!(decoder.decode_word(decoded, tick), raw);
    }

    #[test]
    fn a_grid_decodes_cell_by_cell() {
        let mut table = [0u8; KEYSTREAM_LEN];
        table[0] = 0xFF;
        let decoder = Decoder {
            keystream: Some(table),
        };
        let grid = vec![0x00000000u32; 4];
        let decoded = decoder.decode_grid(&grid, 0);
        assert_eq!(decoded.len(), 4);
        // Only the low byte of the phase-0 key is non-zero in this table.
        assert_eq!(decoded[0], 0x000000FF);
    }

    /// A full-size synthetic ring: the header selects slot 1, which carries
    /// `colour`, and slot 0 is older. No keystream is loaded.
    fn full_ring() -> Vec<u8> {
        let mut bytes = vec![0u8; crate::shm::LAYOUT_BYTES];
        let write = |bytes: &mut [u8], index: usize, tick: u64, color: u32| {
            let base = RECORD0 + index * STRIDE;
            bytes[base + TICK..base + TICK + 8].copy_from_slice(&tick.to_le_bytes());
            for cell in 0..ROWS * COLS {
                let offset = base + GRID + cell * 4;
                bytes[offset..offset + 4].copy_from_slice(&color.to_le_bytes());
            }
        };
        bytes[0..4].copy_from_slice(&2u32.to_le_bytes()); // next write slot 2
        write(&mut bytes, 0, 100, 0x0000_00ff);
        write(&mut bytes, 1, 200, 0x00ff_0000);
        bytes
    }

    #[test]
    fn the_reader_accepts_the_known_ring_and_reports_its_fingerprint() {
        let decoder = Decoder { keystream: None };
        let (matrix, probe, encoding) =
            read_keyboard_checked(&full_ring(), "synthetic", &decoder).unwrap();
        assert_eq!(matrix.get(0, 0), 0x00ff_0000, "slot 1 is newest");
        assert_eq!(probe.newest_tick, 200);
        assert_eq!(probe.layout, crate::shm::LAYOUT_ID);
        assert_eq!(encoding, ColourEncoding::Obfuscated);
        assert_eq!(probe.fingerprint.section_bytes, crate::shm::LAYOUT_BYTES);
    }

    #[test]
    fn the_reader_refuses_an_inconsistent_ring_instead_of_decoding_it() {
        let mut bytes = full_ring();
        // Claim slot 0 is newest while slot 1 still carries the higher tick.
        bytes[0..4].copy_from_slice(&1u32.to_le_bytes());
        let decoder = Decoder { keystream: None };
        let error = read_keyboard_checked(&bytes, "synthetic", &decoder).unwrap_err();
        assert!(
            matches!(error, ShmError::HeaderTickMismatch { .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn a_decoded_colour_outside_the_documented_packing_is_refused() {
        let mut bytes = full_ring();
        // Put a non-zero top byte into every cell of the live slot.
        let base = RECORD0 + STRIDE + GRID;
        for cell in 0..ROWS * COLS {
            let offset = base + cell * 4;
            bytes[offset..offset + 4].copy_from_slice(&0x0100_0000u32.to_le_bytes());
        }
        let decoder = Decoder {
            keystream: Some([0u8; KEYSTREAM_LEN]),
        };
        let error = read_keyboard_checked(&bytes, "synthetic", &decoder).unwrap_err();
        assert!(
            matches!(
                error,
                ShmError::InvalidColour { row: 0, col: 0, value: 0x0100_0000 }
            ),
            "got {error:?}"
        );
    }

    #[test]
    fn the_reader_refuses_a_ring_with_a_different_size() {
        let mut bytes = full_ring();
        bytes.truncate(crate::shm::LAYOUT_BYTES - 8);
        let decoder = Decoder { keystream: None };
        let error = read_keyboard_checked(&bytes, "synthetic", &decoder).unwrap_err();
        assert!(matches!(error, ShmError::TooSmall { .. }), "got {error:?}");
    }
}
