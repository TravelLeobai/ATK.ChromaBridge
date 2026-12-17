//! Getting the UI's attention from the tray.
//!
//! The tray icon lives in the host, because the host is the process that keeps
//! running. The popup the user actually wants is a WinUI 3 window, which can
//! only exist in the app process. So the two talk through a pair of named
//! events:
//!
//! ```text
//! host  --SetEvent(ShowFlyout)-->  app  --shows the tray panel
//! host  --SetEvent(ShowMain)---->  app  --brings the window forward
//! ```
//!
//! If nothing answers — the app was never started, or the user closed it — the
//! host launches it with `--tray-flyout` so the click always does something.

#![cfg(windows)]

use std::path::PathBuf;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};

/// Session-local, so two users on the same machine do not steal each other's
/// tray clicks.
pub const SHOW_FLYOUT_EVENT: &str = r"Local\ATK.ChromaBridge.ShowFlyout";
pub const SHOW_MAIN_EVENT: &str = r"Local\ATK.ChromaBridge.ShowMain";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn signal(name: &str) -> bool {
    let wide_name = wide(name);
    // SAFETY: the name is NUL terminated; the handle is closed immediately.
    unsafe {
        let handle: HANDLE = match OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide_name.as_ptr()))
        {
            Ok(handle) => handle,
            Err(_) => return false,
        };
        let ok = SetEvent(handle).is_ok();
        let _ = CloseHandle(handle);
        ok
    }
}

/// The app executable, if it can be found.
///
/// Checked in this order: beside the host (how a published build ships), then
/// the repository layout (how a development build works).
pub fn app_executable() -> Option<PathBuf> {
    let host = std::env::current_exe().ok()?;
    let directory = host.parent()?.to_path_buf();

    // The rust-reactor UI comes first: it is the foreground app now. The old
    // WinUI/C# executable stays as a fallback for checkouts that have not built
    // the new one yet.
    for name in ["atkbridge-ui.exe", "ATK.ChromaBridge.App.exe"] {
        let beside = directory.join(name);
        if beside.is_file() {
            return Some(beside);
        }
    }

    let mut current = Some(directory);
    for _ in 0..6 {
        let Some(path) = current else { break };
        for candidate in [
            "native/target/release/atkbridge-ui.exe",
            "native/target/debug/atkbridge-ui.exe",
            "src/ATK.ChromaBridge.App/bin/x64/Debug/net10.0-windows10.0.19041.0/ATK.ChromaBridge.App.exe",
            "src/ATK.ChromaBridge.App/bin/x64/Release/net10.0-windows10.0.19041.0/ATK.ChromaBridge.App.exe",
        ] {
            let full = path.join(candidate);
            if full.is_file() {
                return Some(full);
            }
        }
        current = path.parent().map(|parent| parent.to_path_buf());
    }
    None
}

/// Ask the app to show the tray panel, starting it if nothing is listening.
pub fn show_flyout() -> bool {
    if signal(SHOW_FLYOUT_EVENT) {
        tracing::debug!("signalled the app to show the tray panel");
        return true;
    }
    launch(Some("--tray-flyout"))
}

/// Ask the app to show its main window, starting it if nothing is listening.
pub fn show_main() -> bool {
    if signal(SHOW_MAIN_EVENT) {
        tracing::debug!("signalled the app to show the main window");
        return true;
    }
    launch(None)
}

fn launch(argument: Option<&str>) -> bool {
    let Some(exe) = app_executable() else {
        tracing::warn!("no ATK.ChromaBridge.App.exe was found; the tray click has nowhere to go");
        return false;
    };

    let mut command = std::process::Command::new(&exe);
    if let Some(argument) = argument {
        command.arg(argument);
    }
    match command.spawn() {
        Ok(_) => {
            tracing::info!(exe = %exe.display(), argument = ?argument, "launched the UI");
            true
        }
        Err(error) => {
            tracing::error!(%error, "could not launch the UI");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signalling_an_absent_event_is_false_not_a_panic() {
        assert!(!signal(r"Local\ATK.ChromaBridge.NoSuchEvent.For.Test"));
    }

    #[test]
    fn looking_for_the_app_never_panics() {
        let _ = app_executable();
    }

    #[test]
    fn event_names_are_session_scoped() {
        // A Global\ event would need a privilege a normal user does not have and
        // would leak across sessions.
        assert!(SHOW_FLYOUT_EVENT.starts_with(r"Local\"));
        assert!(SHOW_MAIN_EVENT.starts_with(r"Local\"));
    }
}
