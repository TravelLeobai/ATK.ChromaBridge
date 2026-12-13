//! Dynamic bindings for the Razer Chroma send API.
//!
//! `RzChromaSDK64.dll` exports exactly fifteen functions (verified against the
//! shipped binary):
//!
//! ```text
//! Init InitSDK UnInit CreateEffect SetEffect DeleteEffect QueryDevice
//! RegisterEventNotification UnregisterEventNotification
//! CreateKeyboardEffect CreateMouseEffect CreateHeadsetEffect
//! CreateMousepadEffect CreateKeypadEffect CreateChromaLinkEffect
//! ```
//!
//! `ChromaSDKVersion`, `SetEventName` and `GetEventName` are **not** exported by
//! this DLL; they belong to the higher `RzChromatic64.dll` engine layer. Binding
//! them would produce a runtime failure on the first call.
//!
//! Everything here is `__stdcall` (`extern "system"`), loaded by name so a
//! missing export is a reported fact rather than a load-time crash. The bridge
//! never calls these on the lighting path: this exists so the app can offer
//! "also drive my Razer devices" as an explicit, separate choice.

#![cfg(windows)]

use std::sync::OnceLock;
use windows::core::{s, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// `RZRESULT` is a `LONG`; zero is success.
pub type RzResult = i32;

pub const RZRESULT_SUCCESS: RzResult = 0;
pub const RZRESULT_ACCESS_DENIED: RzResult = 5;
pub const RZRESULT_SERVICE_NOT_ACTIVE: RzResult = 1062;
pub const RZRESULT_ALREADY_INITIALIZED: RzResult = 1247;
pub const RZRESULT_DEVICE_NOT_CONNECTED: RzResult = 1167;

/// Device bits, as used by `APPINFOTYPE::SupportedDevice`.
pub mod device_bits {
    pub const KEYBOARD: u32 = 0x01;
    pub const MOUSE: u32 = 0x02;
    pub const HEADSET: u32 = 0x04;
    pub const MOUSEPAD: u32 = 0x08;
    pub const KEYPAD: u32 = 0x10;
    pub const CHROMALINK: u32 = 0x20;
}

pub fn result_name(code: RzResult) -> &'static str {
    match code {
        0 => "success",
        -1 => "invalid",
        5 => "access denied",
        6 => "invalid handle",
        50 => "not supported",
        87 => "invalid parameter",
        1062 => "the Chrome SDK service is not active",
        1152 => "single-instance app",
        1167 => "device not connected",
        1168 => "not found",
        1235 => "request aborted",
        1247 => "already initialized",
        4309 => "resource disabled",
        4319 => "device not available",
        5023 => "not in a valid state",
        _ => "unknown result",
    }
}

/// The Razer SDK's own requirement: the DLL must live in a directory the
/// signature check accepts. Copying it beside the executable fails with
/// `RZRESULT_DLL_INVALID_SIGNATURE` in the engine layer, so this never tries.
pub const LOAD_DIRECTORIES: &[&str] = &[
    r"C:\Windows\System32",
    r"C:\Windows\SysWOW64",
    r"C:\Program Files\Razer Chroma SDK\bin",
    r"C:\Program Files (x86)\Razer Chroma SDK\bin",
];

struct Module {
    handle: HMODULE,
    path: String,
}

// SAFETY: the module handle is process-wide and valid for the process lifetime.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

static MODULE: OnceLock<Option<Module>> = OnceLock::new();

fn module() -> Option<&'static Module> {
    MODULE
        .get_or_init(|| {
            for directory in LOAD_DIRECTORIES {
                let path = format!("{directory}\\RzChromaSDK64.dll");
                if !std::path::Path::new(&path).is_file() {
                    continue;
                }
                let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
                // SAFETY: NUL terminated, and the handle is intentionally kept
                // for the process lifetime.
                match unsafe { LoadLibraryW(windows::core::PCWSTR(wide.as_ptr())) } {
                    Ok(handle) => {
                        return Some(Module {
                            handle,
                            path,
                        })
                    }
                    Err(error) => {
                        tracing::warn!(%error, %path, "LoadLibraryW failed");
                    }
                }
            }
            None
        })
        .as_ref()
}

/// Which documented entry points this DLL actually exposes.
pub fn exported_functions() -> Vec<(&'static str, bool)> {
    const NAMES: &[(&str, PCSTR)] = &[
        ("Init", s!("Init")),
        ("InitSDK", s!("InitSDK")),
        ("UnInit", s!("UnInit")),
        ("CreateEffect", s!("CreateEffect")),
        ("SetEffect", s!("SetEffect")),
        ("DeleteEffect", s!("DeleteEffect")),
        ("QueryDevice", s!("QueryDevice")),
        ("RegisterEventNotification", s!("RegisterEventNotification")),
        (
            "UnregisterEventNotification",
            s!("UnregisterEventNotification"),
        ),
        ("CreateKeyboardEffect", s!("CreateKeyboardEffect")),
        ("CreateMouseEffect", s!("CreateMouseEffect")),
        ("CreateHeadsetEffect", s!("CreateHeadsetEffect")),
        ("CreateMousepadEffect", s!("CreateMousepadEffect")),
        ("CreateKeypadEffect", s!("CreateKeypadEffect")),
        ("CreateChromaLinkEffect", s!("CreateChromaLinkEffect")),
    ];

    let Some(module) = module() else {
        return NAMES.iter().map(|(name, _)| (*name, false)).collect();
    };
    NAMES
        .iter()
        .map(|(name, symbol)| {
            // SAFETY: the module handle is valid for the process lifetime.
            let present = unsafe { GetProcAddress(module.handle, *symbol) }.is_some();
            (*name, present)
        })
        .collect()
}

/// The path the SDK was loaded from, if any.
pub fn loaded_path() -> Option<&'static str> {
    module().map(|module| module.path.as_str())
}

type InitFn = unsafe extern "system" fn() -> RzResult;
type UnInitFn = unsafe extern "system" fn() -> RzResult;

fn symbol<T: Copy>(name: PCSTR) -> Option<T> {
    let module = module()?;
    // SAFETY: the caller asserts `T` matches the documented signature.
    unsafe { GetProcAddress(module.handle, name) }.map(|address| {
        // SAFETY: transmuting a function pointer to its documented signature.
        unsafe { std::mem::transmute_copy::<_, T>(&address) }
    })
}

/// The SDK handle. `Drop` unhooks, so an aborted startup does not leave the SDK
/// initialized and lock other applications out.
pub struct ChromaSdk {
    initialized: bool,
}

impl ChromaSdk {
    /// Load and initialize the SDK.
    ///
    /// Returns a typed error rather than a boolean so the UI can say "the Chroma
    /// service is not running" instead of "failed".
    pub fn init() -> Result<Self, SdkError> {
        let Some(module) = module() else {
            return Err(SdkError::NotInstalled);
        };
        let _ = module;

        let init: InitFn = symbol(s!("Init")).ok_or(SdkError::MissingExport("Init"))?;
        // SAFETY: matching the documented signature.
        let code = unsafe { init() };
        match code {
            RZRESULT_SUCCESS | RZRESULT_ALREADY_INITIALIZED => Ok(Self { initialized: true }),
            other => Err(SdkError::Refused {
                function: "Init",
                code: other,
            }),
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }
}

impl Drop for ChromaSdk {
    fn drop(&mut self) {
        if !self.initialized {
            return;
        }
        if let Some(uninit) = symbol::<UnInitFn>(s!("UnInit")) {
            // SAFETY: matching the documented signature.
            let code = unsafe { uninit() };
            if code != RZRESULT_SUCCESS {
                tracing::warn!(code, reason = result_name(code), "UnInit failed");
            }
        }
        self.initialized = false;
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SdkError {
    #[error("RzChromaSDK64.dll was not found in any loadable directory")]
    NotInstalled,
    #[error("the SDK does not export {0}")]
    MissingExport(&'static str),
    #[error("{function} returned {code} ({})", result_name(*code))]
    Refused { function: &'static str, code: RzResult },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_export_probe_never_panics_without_the_sdk() {
        let exports = exported_functions();
        assert_eq!(exports.len(), 15, "the probe must cover every documented export");
        // On a machine without Razer installed every entry is false, which is a
        // reported fact rather than a failure.
        if loaded_path().is_none() {
            assert!(exports.iter().all(|(_, present)| !present));
        }
    }

    #[test]
    fn result_codes_map_to_something_readable() {
        assert_eq!(result_name(0), "success");
        assert_eq!(result_name(1062), "the Chrome SDK service is not active");
        assert_eq!(result_name(-999), "unknown result");
    }

    #[test]
    fn load_directories_are_absolute() {
        for directory in LOAD_DIRECTORIES {
            assert!(std::path::Path::new(directory).is_absolute(), "{directory}");
        }
    }
}
