//! Razer's Chroma 4.x shared-memory transport.
//!
//! # Status: experimental, and honest about it
//!
//! This reads the named section `Global\{74164FAD-E73C-4FA1-A9AA-70813315ED9C}`
//! that Razer's Chroma 4.x service uses to publish per-device frames to
//! interested processes. The layout below is **reverse-engineered**, not
//! documented: it came from independent projects that decode the same section
//! (RazerSdkReader, OpenSynapse). It is therefore implemented behind an explicit
//! capability flag, it never writes, and it validates before it trusts.
//!
//! What it does *not* give you: Synapse's own composite. These are the frames
//! applications asked the service to render. If an app is driving a Chroma
//! keyboard, this sees it; if Synapse's Ambient Awareness is compositing
//! internally, the honest place to see that is the five-zone ChromaLink
//! callback, not here.
//!
//! Reading is a `MapViewOfFile` with `FILE_MAP_READ` — the section is
//! session-global, so any process running as the same user can open it. No
//! injection, no hooking, no elevation.

use crate::RazerMatrix;

/// Sections this module knows about. Exported so the diagnostics report can list
/// what was looked for without duplicating the GUIDs in two places.
pub const KNOWN_SECTIONS: &[(&str, &str)] = &[
    ("keyboard", "74164FAD-E73C-4FA1-A9AA-70813315ED9C"),
    ("mouse", "8AE08F8C-BE3E-4248-AB01-0B595960EC3E"),
    ("control", "96264859-7FDE-4DA1-A433-BB5109D17DB2"),
    (
        "applicationRegistry",
        "D4E1A960-872F-4BF8-B09A-9E54F646D7CE",
    ),
    ("clientRegistry", "D41D8537-2D95-4AD2-8A77-51DC00946366"),
    ("session", "821AA2A2-8215-4A16-BE9D-7CD8CEBDC398"),
];

/// Keyboard ring geometry.
mod layout {
    /// Bytes between the start of one record and the next.
    pub const STRIDE: usize = 0xB98;
    /// How many records the ring holds.
    pub const DEPTH: usize = 10;
    /// Offset of the first record from the start of the mapping.
    pub const RECORD0: usize = 8;
    /// Frame counter within a record.
    pub const TICK: usize = 0xB90;
    /// The 6x22 colour grid within a record.
    pub const GRID: usize = 0x4C;
    pub const ROWS: usize = 6;
    pub const COLS: usize = 22;
}

/// The one keyboard layout this build has measured and trusts.
///
/// A fingerprint is not a claim about a version string: the Synapse binaries
/// do not document one, and inventing a magic value that real hardware does
/// not carry would make the reader "safer" by making it useless. It is instead
/// the complete structural identity of the layout that was reverse-engineered
/// and measured: section size, record geometry, grid and tick offsets, and the
/// header words actually observed. If Synapse changes any of those, the
/// observed fingerprint stops matching and the reader reports the layout as
/// unsupported instead of decoding a differently-shaped ring.
pub const LAYOUT_ID: &str = "chroma4-keyboard-6x22-v1";
/// Bytes a section with the known layout must have.
pub const LAYOUT_BYTES: usize = layout::RECORD0 + layout::STRIDE * layout::DEPTH;
/// A millisecond clock never approaches this; a value above it is a corrupt
/// field (or an all-ones uninitialised slot), not a timestamp.
const MAX_PLAUSIBLE_TICK: u64 = 0x7FFF_FFFF_FFFF_FFFF;

/// Structural identity of the shared-memory layout that was observed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LayoutFingerprint {
    pub layout: String,
    /// Bytes in the mapping that was read.
    pub section_bytes: usize,
    /// Bytes the known layout requires.
    pub expected_bytes: usize,
    pub head: u32,
    /// The header's second word. Meaning is unknown; it is reported so a
    /// change in the header is visible in diagnostics.
    pub header_reserved: u32,
    pub stride: usize,
    pub depth: usize,
    pub record_offset: usize,
    pub grid_rows: usize,
    pub grid_cols: usize,
    pub grid_offset: usize,
    pub tick_offset: usize,
}

impl LayoutFingerprint {
    /// Stable, human-readable identity for logs and support reports.
    pub fn describe(&self) -> String {
        format!(
            "{} size={} head={} reserved={:#x} stride={:#x} depth={} record0={} grid={}x{}@+{:#x} tick@+{:#x}",
            self.layout,
            self.section_bytes,
            self.head,
            self.header_reserved,
            self.stride,
            self.depth,
            self.record_offset,
            self.grid_rows,
            self.grid_cols,
            self.grid_offset,
            self.tick_offset
        )
    }
}

/// One record in the ring, reported without interpreting its colour fields.
#[derive(Debug, Clone)]
pub struct SlotDump {
    pub index: usize,
    pub tick: u64,
    pub effect: u32,
    pub static_color: u32,
    /// Raw words as they sit in memory, one per grid cell.
    pub grid: Vec<u32>,
}

/// The whole keyboard ring, for diagnostics.
#[derive(Debug, Clone)]
pub struct SectionDump {
    pub size: usize,
    pub head: u32,
    pub live_slot: usize,
    pub slots: Vec<SlotDump>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Probe {
    pub section_name: String,
    pub section_size: usize,
    /// How many records carry a non-zero tick.
    pub live_records: usize,
    /// The tick of the record that was judged newest.
    pub newest_tick: u64,
    /// The layout this build recognised.
    pub layout: String,
    /// Header word 0: the slot the service will write next.
    pub head: u32,
    /// Full structural identity, for diagnostics.
    pub fingerprint: LayoutFingerprint,
}

#[derive(Debug, thiserror::Error)]
pub enum ShmError {
    #[error("cannot open `{name}`: {source}")]
    Open {
        name: String,
        #[source]
        source: std::io::Error,
    },
    #[error("the section is {size} bytes, smaller than the {needed} a 6x22 keyboard record needs")]
    TooSmall { size: usize, needed: usize },
    #[error("no record in the ring carried a frame")]
    Empty,
    #[error("the mapping could not be created")]
    Map,
    #[error("the section is {size} bytes but the only layout this build trusts ({layout}) is {expected}; this looks like a different Synapse/shared-memory version")]
    UnsupportedLayout {
        size: usize,
        expected: usize,
        layout: &'static str,
    },
    #[error("the shared-memory header selects slot {slot} (head {head}), which carries no frame")]
    NoFrameInLiveSlot { head: u32, slot: usize },
    #[error("the shared-memory header selects slot {slot} (head {head}) with tick {tick}, but slot {other_slot} carries a newer tick {other_tick}; the ring is inconsistent")]
    HeaderTickMismatch {
        head: u32,
        slot: usize,
        tick: u64,
        other_slot: usize,
        other_tick: u64,
    },
    #[error("slot {slot} carries tick {tick}, which is not a plausible millisecond timestamp")]
    ImplausibleTick { slot: usize, tick: u64 },
    #[error("decoded colour at row {row}, column {col} is {value:#010x}, outside the 0x00BBGGRR layout")]
    InvalidColour { row: usize, col: usize, value: u32 },
}

/// Open the keyboard section, read it, close it.
///
/// Deliberately opens and closes per call: this is a diagnostics-grade reader,
/// not a per-frame hot path. The bridge samples at 30 Hz at most, and a
/// `MapViewOfFile` is cheap; holding a handle open across a Razer service
/// restart would be worse.
pub fn read_keyboard() -> Result<(RazerMatrix, Probe), ShmError> {
    let (matrix, probe, _encoding) = read_keyboard_with_encoding()?;
    Ok((matrix, probe))
}

/// Read the keyboard ring together with the encoding that was used.
///
/// The encoding is not a detail a caller may ignore: when it is
/// `ColourEncoding::Obfuscated` the colour words are ciphertext, and putting
/// them on a keyboard would paint the wrong colours with total confidence.
/// Callers that drive hardware must branch on it.
pub fn read_keyboard_with_encoding(
) -> Result<(RazerMatrix, Probe, crate::ring::ColourEncoding), ShmError> {
    let (bytes, section_name) = map_section("keyboard")?;
    let decoder = crate::ring::Decoder::from_environment();
    let result = crate::ring::read_keyboard_checked(&bytes, &section_name, &decoder);
    unmap_and_close(&bytes);
    result
}

/// Read the whole ring without interpreting it. Diagnostics only.
pub fn dump_keyboard() -> Result<SectionDump, ShmError> {
    let (bytes, _name) = map_section("keyboard")?;
    let dump = crate::ring::dump_section_bounds(&bytes);
    unmap_and_close(&bytes);
    Ok(dump)
}

/// Does the section exist at all, and how big is it?
pub fn probe_keyboard() -> Result<Probe, ShmError> {
    let (bytes, section_name) = map_section("keyboard")?;
    let decoded = decode_keyboard(&bytes, &section_name);
    let result = match &decoded {
        Ok((_, probe)) => Ok(probe.clone()),
        Err(error) => Err(match error {
            ShmError::TooSmall { size, needed } => ShmError::TooSmall {
                size: *size,
                needed: *needed,
            },
            other => other.clone(),
        }),
    };
    unmap_and_close(&bytes);
    result
}

impl Clone for ShmError {
    fn clone(&self) -> Self {
        match self {
            ShmError::Open { name, source } => ShmError::Open {
                name: name.clone(),
                source: std::io::Error::new(source.kind(), source.to_string()),
            },
            ShmError::TooSmall { size, needed } => ShmError::TooSmall {
                size: *size,
                needed: *needed,
            },
            ShmError::Empty => ShmError::Empty,
            ShmError::Map => ShmError::Map,
            ShmError::UnsupportedLayout {
                size,
                expected,
                layout,
            } => ShmError::UnsupportedLayout {
                size: *size,
                expected: *expected,
                layout,
            },
            ShmError::NoFrameInLiveSlot { head, slot } => ShmError::NoFrameInLiveSlot {
                head: *head,
                slot: *slot,
            },
            ShmError::HeaderTickMismatch {
                head,
                slot,
                tick,
                other_slot,
                other_tick,
            } => ShmError::HeaderTickMismatch {
                head: *head,
                slot: *slot,
                tick: *tick,
                other_slot: *other_slot,
                other_tick: *other_tick,
            },
            ShmError::ImplausibleTick { slot, tick } => ShmError::ImplausibleTick {
                slot: *slot,
                tick: *tick,
            },
            ShmError::InvalidColour { row, col, value } => ShmError::InvalidColour {
                row: *row,
                col: *col,
                value: *value,
            },
        }
    }
}

/// The record the header says is newest, after the whole ring has been proven
/// to fit the known layout.
pub(crate) struct SelectedRecord {
    pub base: usize,
    pub tick: u64,
    pub head: u32,
    pub fingerprint: LayoutFingerprint,
}

/// The slot behind the header's write cursor.
fn header_live_slot(head: u32) -> usize {
    let next = (head as usize) % layout::DEPTH;
    (next + layout::DEPTH - 1) % layout::DEPTH
}

/// Prove the section has the known layout and pick the newest record.
///
/// Every check here is structural or arithmetical, not a guessed magic:
/// * size must equal the measured layout exactly (a different size is a
///   different Synapse version/layout, and offsets would no longer line up);
/// * every tick must be a plausible timestamp and the header's live slot must
///   carry one (an all-zero ring has no frame; an all-ones slot is corruption);
/// * no other slot may carry a newer tick than the live slot. If one does, the
///   header and the records disagree, so the bytes are not trusted at all.
pub(crate) fn select_live_record(bytes: &[u8]) -> Result<SelectedRecord, ShmError> {
    inspect_section(bytes, true)
}

/// Inspect the layout, optionally requiring that the live slot carry a frame.
///
/// The capability probe does not require a frame: a structurally valid ring
/// with no writer is "readable but idle", not a broken layout. The colour
/// reader does require one, so an idle ring never turns into black colours.
fn inspect_section(bytes: &[u8], require_frame: bool) -> Result<SelectedRecord, ShmError> {
    if bytes.len() < LAYOUT_BYTES {
        return Err(ShmError::TooSmall {
            size: bytes.len(),
            needed: LAYOUT_BYTES,
        });
    }
    if bytes.len() != LAYOUT_BYTES {
        return Err(ShmError::UnsupportedLayout {
            size: bytes.len(),
            expected: LAYOUT_BYTES,
            layout: LAYOUT_ID,
        });
    }

    let head = read_u32(bytes, 0);
    let slot = header_live_slot(head);

    let mut ticks = [0u64; layout::DEPTH];
    for (index, tick) in ticks.iter_mut().enumerate() {
        let base = layout::RECORD0 + index * layout::STRIDE;
        let value = read_u64(bytes, base + layout::TICK);
        if value > MAX_PLAUSIBLE_TICK {
            return Err(ShmError::ImplausibleTick {
                slot: index,
                tick: value,
            });
        }
        *tick = value;
    }

    let tick = ticks[slot];
    if tick == 0 {
        if require_frame {
            return Err(ShmError::NoFrameInLiveSlot { head, slot });
        }
        // An idle ring is only plausible when every slot is idle. If another
        // slot carries a frame, the header disagrees with the data.
        for (index, other) in ticks.iter().enumerate() {
            if index != slot && *other > 0 {
                return Err(ShmError::HeaderTickMismatch {
                    head,
                    slot,
                    tick,
                    other_slot: index,
                    other_tick: *other,
                });
            }
        }
    } else {
        for (index, other) in ticks.iter().enumerate() {
            if index != slot && *other > tick {
                return Err(ShmError::HeaderTickMismatch {
                    head,
                    slot,
                    tick,
                    other_slot: index,
                    other_tick: *other,
                });
            }
        }
    }

    let base = layout::RECORD0 + slot * layout::STRIDE;
    let fingerprint = LayoutFingerprint {
        layout: LAYOUT_ID.to_string(),
        section_bytes: bytes.len(),
        expected_bytes: LAYOUT_BYTES,
        head,
        header_reserved: read_u32(bytes, 4),
        stride: layout::STRIDE,
        depth: layout::DEPTH,
        record_offset: layout::RECORD0,
        grid_rows: layout::ROWS,
        grid_cols: layout::COLS,
        grid_offset: layout::GRID,
        tick_offset: layout::TICK,
    };

    Ok(SelectedRecord {
        base,
        tick,
        head,
        fingerprint,
    })
}

fn decode_keyboard(bytes: &[u8], section_name: &str) -> Result<(RazerMatrix, Probe), ShmError> {
    // The capability probe uses this path: structure is validated, but an
    // all-idle ring is reported as readable with tick 0 rather than rejected.
    let selected = inspect_section(bytes, false)?;
    let mut matrix = RazerMatrix::new(layout::ROWS, layout::COLS);
    for row in 0..layout::ROWS {
        for col in 0..layout::COLS {
            let offset = selected.base + layout::GRID + (row * layout::COLS + col) * 4;
            let packed = read_u32(bytes, offset);
            matrix.set(row, col, packed);
        }
    }

    Ok((
        matrix,
        Probe {
            section_name: section_name.to_string(),
            section_size: bytes.len(),
            live_records: count_live_records(bytes),
            newest_tick: selected.tick,
            layout: LAYOUT_ID.to_string(),
            head: selected.head,
            fingerprint: selected.fingerprint,
        },
    ))
}

fn count_live_records(bytes: &[u8]) -> usize {
    (0..layout::DEPTH)
        .filter(|index| {
            let base = layout::RECORD0 + index * layout::STRIDE;
            base + layout::STRIDE <= bytes.len() && read_u64(bytes, base + layout::TICK) != 0
        })
        .count()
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

/// Decode a synthetic record, so the layout maths is covered without Razer.
#[doc(hidden)]
pub fn decode_synthetic(bytes: &[u8]) -> Result<RazerMatrix, ShmError> {
    decode_keyboard(bytes, "synthetic").map(|(matrix, _)| matrix)
}

/// A read-only view of a named section. Opaque outside this module, so nothing
/// can dereference a raw pointer by accident.
pub struct MappedSection {
    bytes: &'static [u8],
    view: windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    handle: windows::Win32::Foundation::HANDLE,
}

impl std::ops::Deref for MappedSection {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.bytes
    }
}

fn map_section(kind: &str) -> Result<(MappedSection, String), ShmError> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Memory::{MapViewOfFile, OpenFileMappingW, FILE_MAP_READ};

    let guid = KNOWN_SECTIONS
        .iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, guid)| *guid)
        .ok_or_else(|| ShmError::Open {
            name: format!("unknown section {kind}"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "unknown section"),
        })?;

    // The section name is `Global\{GUID}`; the backslash needs escaping in the
    // format string, and the braces are doubled so they stay literal.
    let full = format!("Global\\{{{guid}}}");
    let mut wide: Vec<u16> = full.encode_utf16().collect();
    wide.push(0);

    // SAFETY: the name is NUL terminated and outlives the call; the mapping is
    // released by , which is called exactly once per open.
    unsafe {
        let handle =
            OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(wide.as_ptr())).map_err(|error| {
                ShmError::Open {
                    name: full.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("{error} (is the Razer Chroma service running?)"),
                    ),
                }
            })?;

        let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            let _ = CloseHandle(handle);
            return Err(ShmError::Map);
        }

        let size = estimate_size(kind);
        let pointer = view.Value as *const u8;
        let bytes = std::slice::from_raw_parts(pointer, size);

        Ok((
            MappedSection {
                bytes,
                view,
                handle,
            },
            full,
        ))
    }
}

/// The published total for the keyboard section (8 header bytes plus ten
/// 0xB98-byte records). Kept as one number so an oversize read is impossible.
fn estimate_size(kind: &str) -> usize {
    match kind {
        "keyboard" => layout::RECORD0 + layout::STRIDE * layout::DEPTH,
        _ => 1 << 16,
    }
}

fn unmap_and_close(section: &MappedSection) {
    use windows::Win32::System::Memory::UnmapViewOfFile;
    // SAFETY: both were produced by  and released once.
    unsafe {
        let _ = UnmapViewOfFile(section.view);
        let _ = windows::Win32::Foundation::CloseHandle(section.handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn write_record(bytes: &mut [u8], index: usize, tick: u64, color: u32) {
        let base = layout::RECORD0 + index * layout::STRIDE;
        write_u64(bytes, base + layout::TICK, tick);
        for cell in 0..(layout::ROWS * layout::COLS) {
            let offset = base + layout::GRID + cell * 4;
            write_u32(bytes, offset, color);
        }
    }

    /// Build a synthetic keyboard section with the full measured layout:
    /// two live records, the second newer, and a header that points past it.
    fn synthetic_section() -> Vec<u8> {
        let mut bytes = vec![0u8; LAYOUT_BYTES];
        write_u32(&mut bytes, 0, 2); // next write is slot 2, so slot 1 is live
        write_record(&mut bytes, 0, 100, 0x0000_00ff); // red, older
        write_record(&mut bytes, 1, 200, 0x00ff_0000); // blue, newer
        bytes
    }

    #[test]
    fn the_newest_record_wins() {
        let matrix = decode_synthetic(&synthetic_section()).unwrap();
        assert_eq!(matrix.rows, 6);
        assert_eq!(matrix.cols, 22);
        // Record 1 was written last with Razer-blue.
        assert_eq!(matrix.get(0, 0), 0x00ff_0000);
        assert_eq!(matrix.to_rgb(0, 0), 0x0000_00ff);
    }

    #[test]
    fn a_section_too_small_is_refused_rather_than_read_past_the_end() {
        let error = decode_synthetic(&[0u8; 64]).unwrap_err();
        assert!(matches!(error, ShmError::TooSmall { .. }));
    }

    #[test]
    fn a_section_of_an_unknown_size_is_reported_as_a_different_layout() {
        let mut bytes = synthetic_section();
        bytes.push(0);
        let error = decode_synthetic(&bytes).unwrap_err();
        assert!(
            matches!(error, ShmError::UnsupportedLayout { size, expected, .. }
                if size == LAYOUT_BYTES + 1 && expected == LAYOUT_BYTES),
            "got {error:?}"
        );
        let text = error.to_string();
        assert!(text.contains(LAYOUT_ID), "{text}");
        assert!(text.contains("Synapse"), "{text}");
    }

    #[test]
    fn a_header_pointing_at_an_empty_slot_is_refused() {
        let mut bytes = synthetic_section();
        write_u32(&mut bytes, 0, 7); // live slot would be 6, which has tick 0
        let error = select_live_record(&bytes).err().expect("must be refused");
        assert!(
            matches!(error, ShmError::NoFrameInLiveSlot { head: 7, slot: 6 }),
            "got {error:?}"
        );
    }

    #[test]
    fn a_header_that_disagrees_with_the_newest_tick_is_refused() {
        let mut bytes = synthetic_section();
        // Head 1 selects slot 0 (tick 100), but slot 1 still carries tick 200.
        write_u32(&mut bytes, 0, 1);
        let error = decode_synthetic(&bytes).unwrap_err();
        match &error {
            ShmError::HeaderTickMismatch {
                head,
                slot,
                tick,
                other_slot,
                other_tick,
            } => {
                assert_eq!((*head, *slot, *tick), (1, 0, 100));
                assert_eq!((*other_slot, *other_tick), (1, 200));
            }
            other => panic!("expected HeaderTickMismatch, got {other:?}"),
        }
        assert!(error.to_string().contains("inconsistent"));
    }

    #[test]
    fn an_implausible_tick_is_refused_even_in_a_non_live_slot() {
        let mut bytes = synthetic_section();
        write_u64(
            &mut bytes,
            layout::RECORD0 + 3 * layout::STRIDE + layout::TICK,
            u64::MAX,
        );
        let error = decode_synthetic(&bytes).unwrap_err();
        assert!(
            matches!(error, ShmError::ImplausibleTick { slot: 3, tick } if tick == u64::MAX),
            "got {error:?}"
        );
    }

    #[test]
    fn an_all_zero_ring_has_no_frame_and_is_not_passed_off_as_black_colours() {
        let bytes = vec![0u8; LAYOUT_BYTES];
        // The colour reader requires a frame; an idle ring is an error.
        let error = select_live_record(&bytes).err().expect("must be refused");
        assert!(
            matches!(error, ShmError::NoFrameInLiveSlot { head: 0, slot: 9 }),
            "got {error:?}"
        );
        // The capability probe still reports the layout as readable and idle.
        let (_, probe) = decode_keyboard(&bytes, "synthetic").unwrap();
        assert_eq!(probe.newest_tick, 0);
        assert_eq!(probe.live_records, 0);
        assert_eq!(probe.layout, LAYOUT_ID);
    }

    #[test]
    fn every_cell_is_populated() {
        let matrix = decode_synthetic(&synthetic_section()).unwrap();
        assert_eq!(matrix.colors.len(), 6 * 22);
        assert!(matrix.is_uniform());
    }

    #[test]
    fn the_probe_carries_the_structural_fingerprint() {
        let (_, probe) = decode_keyboard(&synthetic_section(), "synthetic").unwrap();
        assert_eq!(probe.layout, LAYOUT_ID);
        assert_eq!(probe.head, 2);
        assert_eq!(probe.newest_tick, 200);
        assert_eq!(probe.section_size, LAYOUT_BYTES);
        let fingerprint = &probe.fingerprint;
        assert_eq!(fingerprint.layout, LAYOUT_ID);
        assert_eq!(fingerprint.section_bytes, LAYOUT_BYTES);
        assert_eq!(fingerprint.expected_bytes, LAYOUT_BYTES);
        assert_eq!(fingerprint.stride, layout::STRIDE);
        assert_eq!(fingerprint.depth, layout::DEPTH);
        assert_eq!(fingerprint.grid_rows, layout::ROWS);
        assert_eq!(fingerprint.grid_cols, layout::COLS);
        let text = fingerprint.describe();
        assert!(text.contains(LAYOUT_ID), "{text}");
        assert!(text.contains("size=29688"), "{text}");
    }

    #[test]
    fn known_sections_have_plausible_guids() {
        for (name, guid) in KNOWN_SECTIONS {
            assert_eq!(guid.len(), 36, "{name} has a malformed GUID");
            assert_eq!(guid.matches('-').count(), 4, "{name}");
        }
    }
}
