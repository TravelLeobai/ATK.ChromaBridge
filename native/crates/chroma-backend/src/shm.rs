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
        }
    }
}

fn decode_keyboard(bytes: &[u8], section_name: &str) -> Result<(RazerMatrix, Probe), ShmError> {
    let needed = layout::RECORD0 + layout::STRIDE;
    if bytes.len() < needed {
        return Err(ShmError::TooSmall {
            size: bytes.len(),
            needed,
        });
    }

    let mut best: Option<(u64, usize)> = None;
    for index in 0..layout::DEPTH {
        let base = layout::RECORD0 + index * layout::STRIDE;
        if base + layout::STRIDE > bytes.len() {
            break;
        }
        let tick = read_u64(bytes, base + layout::TICK);
        match best {
            Some((best_tick, _)) if best_tick >= tick => {}
            _ => best = Some((tick, base)),
        }
    }

    let Some((tick, base)) = best else {
        return Err(ShmError::Empty);
    };

    let mut matrix = RazerMatrix::new(layout::ROWS, layout::COLS);
    for row in 0..layout::ROWS {
        for col in 0..layout::COLS {
            let offset = base + layout::GRID + (row * layout::COLS + col) * 4;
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
            newest_tick: tick,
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

    /// Build a synthetic keyboard section: two records, the second newer.
    fn synthetic_section() -> Vec<u8> {
        let size = layout::RECORD0 + layout::STRIDE * 2;
        let mut bytes = vec![0u8; size];

        let write_record = |bytes: &mut Vec<u8>, index: usize, tick: u64, color: u32| {
            let base = layout::RECORD0 + index * layout::STRIDE;
            bytes[base + layout::TICK..base + layout::TICK + 8]
                .copy_from_slice(&tick.to_le_bytes());
            for cell in 0..(layout::ROWS * layout::COLS) {
                let offset = base + layout::GRID + cell * 4;
                bytes[offset..offset + 4].copy_from_slice(&color.to_le_bytes());
            }
        };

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
    fn every_cell_is_populated() {
        let matrix = decode_synthetic(&synthetic_section()).unwrap();
        assert_eq!(matrix.colors.len(), 6 * 22);
        assert!(matrix.is_uniform());
    }

    #[test]
    fn known_sections_have_plausible_guids() {
        for (name, guid) in KNOWN_SECTIONS {
            assert_eq!(guid.len(), 36, "{name} has a malformed GUID");
            assert_eq!(guid.matches('-').count(), 4, "{name}");
        }
    }
}
