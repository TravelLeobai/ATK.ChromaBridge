//! Detection: is Razer's stack here, and what can it do for us?
//!
//! Two rules:
//! 1. Detection never writes, never loads a device, never asks Razer for
//!    permission. It looks, and reports.
//! 2. "Installed" and "running" are separate facts. Synapse 4 restarts its
//!    services on update and the bridge has to survive that, so nothing here is
//!    cached beyond a single call.
//!
//! The service and process names below are the ones Synapse 4 / Chroma 4.x
//! actually install. They are listed as a set rather than a single name because
//! the set has changed across generations and will change again.

use crate::{ChromaCapability, ReadRoute};

/// Services that mean "the Chroma plumbing is installed and can be started".
pub const SERVICE_NAMES: &[&str] = &[
    "Razer Chroma SDK Service",
    "Razer Chroma SDK Server",
    "Razer Chroma Stream Server",
    "Razer Central Service",
];

/// Processes that mean "something Razer is alive in this session".
pub const PROCESS_NAMES: &[&str] = &[
    "RzSDKService.exe",
    "RzSDKServer.exe",
    "RzChromaConnectServer.exe",
    "RzChromaStreamServer.exe",
    "RazerAppEngine.exe",
    "RazerExperienceService.exe",
    "RazerCentralService.exe",
];

/// Inspect this machine.
pub fn inspect() -> ChromaCapability {
    let inspected_paths: Vec<(String, bool)> = crate::candidate_dll_paths()
        .into_iter()
        .map(|path| {
            let exists = path.is_file();
            (path.display().to_string(), exists)
        })
        .collect();

    let sdk_installed = inspected_paths
        .iter()
        .any(|(path, exists)| *exists && path.ends_with("RzChromaSDK64.dll"));
    let connect_sdk_installed = inspected_paths.iter().any(|(path, exists)| {
        *exists
            && (path.ends_with("RzChromaConnectAPI64.dll")
                || path.ends_with("RzChromaBroadcastAPI64.dll"))
    });

    let service_running = platforms::service_running();
    let synapse_running = platforms::process_running();

    let mut notes = Vec::new();
    if !sdk_installed {
        notes.push(
            "RzChromaSDK64.dll was not found in any directory the SDK accepts. Install Razer \
             Synapse and enable the Chroma Connect module to get the write path."
                .to_string(),
        );
    }
    if sdk_installed && !service_running {
        notes.push(
            "The Chroma SDK is installed but no Chroma service is running. Synapse may be \
             restarting; this is re-checked on every status request rather than cached."
                .to_string(),
        );
    }
    if !connect_sdk_installed {
        notes.push(
            "The Chroma Connect / Broadcast SDK is not installed, so the five-zone read route is \
             unavailable even with an AppID."
                .to_string(),
        );
    }
    if let Some(path) = crate::broadcast_whitelist_path() {
        notes.push(format!(
            "Razer's AppID whitelist is present at {}. An AppID has to be issued by Razer for \
             it; this build never invents or borrows one.",
            path.display()
        ));
    }

    ChromaCapability {
        sdk_installed,
        connect_sdk_installed,
        service_running,
        synapse_running,
        can_write_effects: sdk_installed && service_running,
        // The read capabilities are decided by `capability_with_probe`, which
        // either has an AppID or a mapping to show for itself.
        can_read_chromalink: false,
        can_read_keyboard_matrix: false,
        can_read_keyboard_matrix_decoded: false,
        can_read_ambient: false,
        best_route: ReadRoute::None,
        inspected_paths,
        notes,
    }
}

#[cfg(windows)]
mod platforms {
    use super::{PROCESS_NAMES, SERVICE_NAMES};
    use windows::core::PCWSTR;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
        SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn service_running() -> bool {
        // SAFETY: every handle opened here is closed before returning.
        unsafe {
            let Ok(manager) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            else {
                return false;
            };
            let mut running = false;
            for name in SERVICE_NAMES {
                let encoded = wide(name);
                let Ok(service) =
                    OpenServiceW(manager, PCWSTR(encoded.as_ptr()), SERVICE_QUERY_STATUS)
                else {
                    continue;
                };
                let mut status = SERVICE_STATUS::default();
                if QueryServiceStatus(service, &mut status).is_ok()
                    && status.dwCurrentState == SERVICE_RUNNING
                {
                    running = true;
                }
                let _ = CloseServiceHandle(service);
                if running {
                    break;
                }
            }
            let _ = CloseServiceHandle(manager);
            running
        }
    }

    pub fn process_running() -> bool {
        // SAFETY: the snapshot handle is closed before returning, and the entry
        // size is set as the API requires.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return false;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut found = false;
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let length = entry
                        .szExeFile
                        .iter()
                        .position(|c| *c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..length]);
                    if PROCESS_NAMES
                        .iter()
                        .any(|candidate| candidate.eq_ignore_ascii_case(&name))
                    {
                        found = true;
                        break;
                    }
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = windows::Win32::Foundation::CloseHandle(snapshot);
            found
        }
    }
}

#[cfg(not(windows))]
mod platforms {
    pub fn service_running() -> bool {
        false
    }

    pub fn process_running() -> bool {
        false
    }
}
