//! Per-user autostart.
//!
//! The *host* owns this, not the UI. The host is the process that must survive
//! and keep the lighting running, so pointing the Run key at the app would give
//! the user a window at sign-in and no lighting until they opened it.
//!
//! `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run` needs no
//! elevation, which is the whole reason to use it rather than a scheduled task.

#![cfg(windows)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "ATK.ChromaBridge.Host";

fn wide(text: &str) -> Vec<u16> {
    OsString::from(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn open(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let path = wide(RUN_KEY);
    let mut key = HKEY::default();
    // SAFETY: the path is NUL terminated and outlives the call.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            access,
            &mut key,
        )
    };
    (status == ERROR_SUCCESS).then_some(key)
}

/// The command line this host would write: its own path, quoted.
pub fn command_line() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\"", exe.display()))
}

/// What the Run key currently holds, if anything.
pub fn current_value() -> Option<String> {
    let key = open(KEY_QUERY_VALUE)?;
    let name = wide(VALUE_NAME);
    let mut buffer = vec![0u8; 1024];
    let mut size = buffer.len() as u32;
    let mut kind = REG_SZ;

    // SAFETY: the buffer length is passed by pointer and updated by the API.
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        )
    };
    let _ = unsafe { RegCloseKey(key) };

    if status != ERROR_SUCCESS {
        return None;
    }

    let bytes = &buffer[..size as usize];
    let mut utf16 = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.windows(2).step_by(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            break;
        }
        utf16.push(unit);
    }
    Some(String::from_utf16_lossy(&utf16))
}

/// True when the Run key points at this host.
pub fn is_enabled() -> bool {
    let Some(expected) = command_line() else {
        return false;
    };
    match current_value() {
        Some(value) => value.eq_ignore_ascii_case(&expected),
        None => false,
    }
}

/// Enable or disable autostart. Returns a human-readable detail either way, so
/// the UI can show exactly what happened instead of a bare success flag.
pub fn set(enabled: bool) -> (bool, String) {
    let Some(key) = open(KEY_SET_VALUE) else {
        return (
            false,
            format!("could not open HKCU\\{RUN_KEY} for writing (policy may forbid it)"),
        );
    };
    let name = wide(VALUE_NAME);

    let (result, detail) = if enabled {
        match command_line() {
            Some(command) => {
                let data = wide(&command);
                // SAFETY: `data` is a live UTF-16 buffer and the slice covers
                // exactly its length, terminator included.
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        data.as_ptr() as *const u8,
                        data.len() * std::mem::size_of::<u16>(),
                    )
                };
                // SAFETY: the key is open for writing and `bytes` outlives the call.
                let status = unsafe {
                    RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes))
                };
                if status == ERROR_SUCCESS {
                    (true, command)
                } else {
                    (false, format!("RegSetValueExW returned {status:?}"))
                }
            }
            None => (false, "could not determine the host's own path".to_string()),
        }
    } else {
        // SAFETY: the key is open for writing.
        let status = unsafe { RegDeleteValueW(key, PCWSTR(name.as_ptr())) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            (false, "removed from the Run key".to_string())
        } else {
            (true, format!("RegDeleteValueW returned {status:?}"))
        }
    };

    let _ = unsafe { RegCloseKey(key) };
    (result, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_quoted_and_absolute() {
        let command = command_line().expect("the test process has a path");
        assert!(
            command.starts_with('"') && command.ends_with('"'),
            "{command}"
        );
        let inner = &command[1..command.len() - 1];
        assert!(std::path::Path::new(inner).is_absolute(), "{inner}");
    }

    #[test]
    fn reading_the_current_value_never_panics() {
        // Whatever it holds — nothing, a stale path, someone else's value — the
        // read is safe and reports what is there.
        let _ = current_value();
        let _ = is_enabled();
    }
}
