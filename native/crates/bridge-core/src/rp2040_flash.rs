//! RP2040-Zero UF2 flashing helper built into ATK Bridge.
//!
//! Detects a mounted `RPI-RP2` BOOTSEL drive (never touching `G:\` or any non-RP2040
//! target), validates the UF2 image magic and `INFO_UF2.TXT`, and copies the
//! firmware to the drive root.

use std::fs;
use std::path::{Path, PathBuf};

const UF2_MAGIC_START0: u32 = 0x0A32_4655;
const UF2_MAGIC_START1: u32 = 0x9E5D_5157;
const UF2_MAGIC_END: u32 = 0x0AB1_6F30;

/// Validate that `bytes` is a non-empty UF2 image with valid block magic.
pub fn validate_uf2(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 512 || bytes.len() % 512 != 0 {
        return Err(format!(
            "invalid UF2 size {} bytes (must be a non-zero multiple of 512)",
            bytes.len()
        ));
    }
    let m0 = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let m1 = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let mend = u32::from_le_bytes(bytes[508..512].try_into().unwrap());
    if m0 != UF2_MAGIC_START0 || m1 != UF2_MAGIC_START1 || mend != UF2_MAGIC_END {
        return Err("file does not have valid UF2 block magic".into());
    }
    Ok(())
}

/// Check if `drive_root` looks like a genuine RP2040 BOOTSEL (`RPI-RP2`) drive.
pub fn is_rp2040_bootsel_drive(drive_root: &Path) -> bool {
    let text = drive_root.to_string_lossy();
    if text.starts_with('G') || text.starts_with('g') {
        return false;
    }
    let info_path = drive_root.join("INFO_UF2.TXT");
    let Ok(info) = fs::read_to_string(&info_path) else {
        return false;
    };
    info.contains("RP2040") || info.contains("RPI-RP2")
}

/// Scan local drive letters (excluding `G:\`) for a mounted `RPI-RP2` BOOTSEL drive.
#[cfg(windows)]
pub fn find_rpi_rp2_drives() -> Vec<PathBuf> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    const DRIVE_REMOVABLE: u32 = 2;

    let mask = unsafe { GetLogicalDrives() };
    let mut found = Vec::new();
    for idx in 0..26u8 {
        if (mask & (1 << idx)) == 0 {
            continue;
        }
        let letter = (b'A' + idx) as char;
        if letter == 'G' {
            continue;
        }
        let root_str = format!("{letter}:\\");
        let wide: Vec<u16> = root_str.encode_utf16().chain(std::iter::once(0)).collect();
        let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if dtype != DRIVE_REMOVABLE {
            continue;
        }
        let path = PathBuf::from(root_str);
        if is_rp2040_bootsel_drive(&path) {
            found.push(path);
        }
    }
    found
}

#[cfg(not(windows))]
pub fn find_rpi_rp2_drives() -> Vec<PathBuf> {
    Vec::new()
}

/// Locate `ATK-Zero-Lab.uf2` from an explicit path, next to the running binary,
/// or in the workspace outputs.
pub fn resolve_uf2_path(explicit: Option<&Path>) -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    if let Some(path) = explicit {
        candidates.push(path.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("firmware").join("ATK-Zero-Lab.uf2"));
            candidates.push(dir.join("ATK-Zero-Lab.uf2"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets").join("firmware").join("ATK-Zero-Lab.uf2"));
        candidates.push(
            cwd.join("firmware")
                .join("ATK.UsbLampArray")
                .join("ATK-Zero-Lab.uf2"),
        );
    }
    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        Ok(found)
    } else {
        Err("ATK-Zero-Lab.uf2 not found next to the application or in assets/firmware/".into())
    }
}

/// Flash a validated UF2 image onto a detected `RPI-RP2` drive.
pub fn flash_uf2_to_drive(uf2_path: &Path, drive_root: &Path) -> Result<String, String> {
    if !is_rp2040_bootsel_drive(drive_root) {
        return Err(format!(
            "{} is not an RP2040 BOOTSEL (RPI-RP2) drive; refusing to write",
            drive_root.display()
        ));
    }
    let bytes = fs::read(uf2_path)
        .map_err(|e| format!("failed to read {}: {e}", uf2_path.display()))?;
    validate_uf2(&bytes)?;
    let dest = drive_root.join("ATK-Zero-Lab.uf2");
    fs::write(&dest, &bytes)
        .map_err(|e| format!("failed to write {}: {e}", dest.display()))?;
    Ok(format!(
        "flashed {} ({} bytes) to {}; RP2040-Zero will reboot automatically",
        uf2_path.display(),
        bytes.len(),
        dest.display()
    ))
}

/// High-level helper: locate the UF2 and flash it to the single mounted `RPI-RP2` drive.
pub fn flash_rp2040_auto(explicit_uf2: Option<&Path>) -> Result<String, String> {
    let uf2 = resolve_uf2_path(explicit_uf2)?;
    let drives = find_rpi_rp2_drives();
    match drives.as_slice() {
        [] => Err(
            "no RPI-RP2 drive found: unplug RP2040-Zero, hold BOOT, and plug it back in first"
                .into(),
        ),
        [drive] => flash_uf2_to_drive(&uf2, drive),
        many => Err(format!(
            "multiple RPI-RP2 drives found ({}); keep only one RP2040-Zero in BOOTSEL mode",
            many.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_uf2_accepts_valid_block_and_rejects_garbage() {
        let mut block = vec![0u8; 512];
        block[0..4].copy_from_slice(&UF2_MAGIC_START0.to_le_bytes());
        block[4..8].copy_from_slice(&UF2_MAGIC_START1.to_le_bytes());
        block[508..512].copy_from_slice(&UF2_MAGIC_END.to_le_bytes());
        assert!(validate_uf2(&block).is_ok());

        block[0] = 0;
        assert!(validate_uf2(&block).is_err());
        assert!(validate_uf2(&[0u8; 100]).is_err());
    }

    #[test]
    fn g_drive_and_non_rp2040_drives_are_refused() {
        assert!(!is_rp2040_bootsel_drive(Path::new(r"G:\")));
        let temp = std::env::temp_dir().join("atk_rp2040_test_fake_drive");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(temp.join("INFO_UF2.TXT"), "Model: Raspberry Pi RP2350").unwrap();
        assert!(!is_rp2040_bootsel_drive(&temp));

        fs::write(
            temp.join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\r\nModel: Raspberry Pi RP2\r\nBoard-ID: RPI-RP2",
        )
        .unwrap();
        assert!(is_rp2040_bootsel_drive(&temp));
        let _ = fs::remove_dir_all(&temp);
    }
}
