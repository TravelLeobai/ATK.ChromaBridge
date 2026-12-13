//! The ChromaLink broadcast callback — the documented-ish way to *receive*.
//!
//! `RzChromaConnectAPI64.dll` / `RzChromaBroadcastAPI64.dll` export five
//! functions:
//!
//! ```text
//! Init  UnInit  RegisterEventNotification  RegisterKeyboardEventNotification
//! UnRegisterEventNotification
//! ```
//!
//! `Init` takes a **Razer-issued application GUID**. The whitelist lives in
//! `broadcast.dat` next to the DLL and an unknown GUID is refused with
//! `RZRESULT_ACCESS_DENIED`. This module never invents one: without a configured
//! AppID it reports that the route is unavailable.
//!
//! The callback delivers a twenty-byte payload — five `0x00BBGGRR` colours —
//! which is what Synapse is currently rendering, **Ambient Awareness included**,
//! contracted to five zones. That is the honest scope: five zones, not the
//! keyboard matrix.
//!
//! `RegisterKeyboardEventNotification` is the matrix sibling. It is undocumented,
//! has no public header, and no public sample uses it. It is probed for presence
//! and reported, but not called.

#![cfg(windows)]

use crate::{RazerMatrix, ReadRoute};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{s, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// Razer packs colours `0x00BBGGRR`; this struct holds them exactly as received.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChromaLinkColors {
    pub zones: [u32; 5],
}

impl ChromaLinkColors {
    pub fn to_rgb(&self) -> [u32; 5] {
        self.zones.map(|packed| {
            let r = packed & 0xff;
            let g = (packed >> 8) & 0xff;
            let b = (packed >> 16) & 0xff;
            (r << 16) | (g << 8) | b
        })
    }

    pub fn is_dark(&self) -> bool {
        self.zones.iter().all(|value| value & 0x00ff_ffff == 0)
    }
}

/// `RZAPPID` is a GUID on the wire.
pub type RzAppId = windows::core::GUID;

const CANDIDATE_LIBRARIES: &[&str] = &[
    r"C:\Windows\System32\RzChromaBroadcastAPI64.dll",
    r"C:\Windows\System32\RzChromaConnectAPI64.dll",
    r"C:\Program Files (x86)\Razer\ChromaBroadcast\bin\RzChromaBroadcastAPI64.dll",
    r"C:\Program Files (x86)\Razer\ChromaBroadcast\bin\RzChromaConnectAPI64.dll",
];

/// Shared state the callback writes into.
///
/// The callback runs on Razer's thread, so everything it touches is atomic or
/// behind a lock, and it never allocates.
struct Shared {
    latest: Mutex<ChromaLinkColors>,
    frames: std::sync::atomic::AtomicU64,
    running: AtomicBool,
}

/// A registered callback.
///
/// Keeping the `Arc<Shared>` alive for the registration's lifetime is the
/// caller's job, which is why this type owns it.
pub struct BroadcastReceiver {
    shared: Arc<Shared>,
    module: HMODULE,
    registered: bool,
    keyboard_sibling_exported: bool,
}

// SAFETY: the module handle is process-wide; all shared state is synchronised.
unsafe impl Send for BroadcastReceiver {}

impl BroadcastReceiver {
    /// Which of the five exports the installed DLLs provide.
    pub fn probe_exports() -> Vec<(&'static str, bool)> {
        const NAMES: &[(&str, PCSTR)] = &[
            ("Init", s!("Init")),
            ("UnInit", s!("UnInit")),
            ("RegisterEventNotification", s!("RegisterEventNotification")),
            (
                "RegisterKeyboardEventNotification",
                s!("RegisterKeyboardEventNotification"),
            ),
            (
                "UnRegisterEventNotification",
                s!("UnRegisterEventNotification"),
            ),
        ];

        let Some(module) = load_any() else {
            return NAMES.iter().map(|(name, _)| (*name, false)).collect();
        };
        NAMES
            .iter()
            .map(|(name, symbol)| {
                // SAFETY: valid module handle.
                let present = unsafe { GetProcAddress(module, *symbol) }.is_some();
                (*name, present)
            })
            .collect()
    }

    /// Register for ChromaLink frames.
    ///
    /// `appid` must be a GUID Razer has issued. Anything else fails with
    /// `RZRESULT_ACCESS_DENIED` and this returns the reason verbatim.
    pub fn register(appid: RzAppId) -> Result<Self, BroadcastError> {
        let module = load_any().ok_or(BroadcastError::NotInstalled)?;

        // SAFETY: the function pointers are used with their documented
        // signatures; the module stays loaded for the process lifetime.
        unsafe {
            let init: unsafe extern "system" fn(RzAppId) -> i32 =
                resolve(module, s!("Init")).ok_or(BroadcastError::MissingExport("Init"))?;
            let code = init(appid);
            if code != 0 {
                return Err(BroadcastError::Refused {
                    function: "Init",
                    code,
                });
            }

            let register: unsafe extern "system" fn(Option<extern "C" fn(i32, *const u8)>) -> i32 =
                resolve(module, s!("RegisterEventNotification"))
                    .ok_or(BroadcastError::MissingExport("RegisterEventNotification"))?;

            let shared = Arc::new(Shared {
                latest: Mutex::new(ChromaLinkColors::default()),
                frames: std::sync::atomic::AtomicU64::new(0),
                running: AtomicBool::new(true),
            });
            let callback_state = Arc::clone(&shared);
            CALLBACK_STATE.with(|slot| {
                // The slot holds a leaked pointer so the callback can reach it
                // without capturing, which a plain fn pointer cannot do.
                *slot.borrow_mut() = Some(Arc::into_raw(callback_state));
            });

            let code = register(Some(on_chroma_event));
            if code != 0 {
                let _ = resolve::<unsafe extern "system" fn() -> i32>(module, s!("UnInit"))
                    .map(|uninit| uninit());
                return Err(BroadcastError::Refused {
                    function: "RegisterEventNotification",
                    code,
                });
            }

            let keyboard_sibling_exported =
                GetProcAddress(module, s!("RegisterKeyboardEventNotification")).is_some();

            Ok(Self {
                shared,
                module,
                registered: true,
                keyboard_sibling_exported,
            })
        }
    }

    /// The most recent frame.
    pub fn latest(&self) -> ChromaLinkColors {
        *self.shared.latest.lock()
    }

    pub fn frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Relaxed)
    }

    /// Whether the undocumented keyboard-matrix export is present. Reported, not
    /// called: it has no public header and calling an unknown ABI on a live
    /// Razer service is not something to guess at.
    pub fn keyboard_matrix_export_present(&self) -> bool {
        self.keyboard_sibling_exported
    }

    pub fn route(&self) -> ReadRoute {
        ReadRoute::ChromaLinkBroadcast
    }

    /// A keyboard matrix is never produced by this route, and saying otherwise
    /// would be the exact mistake this project is built to avoid.
    pub fn keyboard_matrix(&self) -> Option<RazerMatrix> {
        None
    }
}

impl Drop for BroadcastReceiver {
    fn drop(&mut self) {
        if !self.registered {
            return;
        }
        // SAFETY: matching the documented signature.
        unsafe {
            if let Some(unregister) = resolve::<unsafe extern "system" fn() -> i32>(
                self.module,
                s!("UnRegisterEventNotification"),
            ) {
                let _ = unregister();
            }
            if let Some(uninit) =
                resolve::<unsafe extern "system" fn() -> i32>(self.module, s!("UnInit"))
            {
                let _ = uninit();
            }
        }
        self.shared.running.store(false, Ordering::Release);
        CALLBACK_STATE.with(|slot| {
            if let Some(pointer) = slot.borrow_mut().take() {
                // SAFETY: the pointer came from `Arc::into_raw` in `register`
                // and is reclaimed exactly once.
                drop(unsafe { Arc::from_raw(pointer) });
            }
        });
        self.registered = false;
    }
}

thread_local! {
    /// The callback's only handle on the Rust side. One registration per thread
    /// is enough: the bridge registers once and never nests.
    static CALLBACK_STATE: std::cell::RefCell<Option<*const Shared>> =
        const { std::cell::RefCell::new(None) };
}

/// The callback Razer calls. `extern "C"` because the Connect/Broadcast API is
/// `__cdecl`, unlike `RzChromaSDK`'s `__stdcall`.
///
/// The payload is five `u32` colours. It is copied, never retained, and the
/// pointer is null-checked: this runs inside a vendor service's call stack and
/// must not panic.
extern "C" fn on_chroma_event(_event: i32, payload: *const u8) {
    if payload.is_null() {
        return;
    }
    let pointer = CALLBACK_STATE.with(|slot| *slot.borrow());
    let Some(pointer) = pointer else {
        return;
    };
    // SAFETY: the pointer is the live `Arc<Shared>` installed by `register`,
    // and it outlives the registration.
    let shared = unsafe { &*pointer };

    // SAFETY: the documented payload is twenty bytes; read exactly that.
    let bytes = unsafe { std::slice::from_raw_parts(payload, 20) };
    let mut zones = [0u32; 5];
    for (index, zone) in zones.iter_mut().enumerate() {
        let offset = index * 4;
        *zone = u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]);
    }

    *shared.latest.lock() = ChromaLinkColors { zones };
    shared
        .frames
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn load_any() -> Option<HMODULE> {
    for path in CANDIDATE_LIBRARIES {
        if !std::path::Path::new(path).is_file() {
            continue;
        }
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: NUL terminated; the handle is kept for the process lifetime.
        if let Ok(handle) = unsafe { LoadLibraryW(windows::core::PCWSTR(wide.as_ptr())) } {
            return Some(handle);
        }
    }
    None
}

unsafe fn resolve<T: Copy>(module: HMODULE, name: PCSTR) -> Option<T> {
    // SAFETY: the caller asserts the signature.
    unsafe { GetProcAddress(module, name) }
        .map(|address| unsafe { std::mem::transmute_copy::<_, T>(&address) })
}

#[derive(Debug, thiserror::Error)]
pub enum BroadcastError {
    #[error("neither RzChromaBroadcastAPI64.dll nor RzChromaConnectAPI64.dll was found")]
    NotInstalled,
    #[error("the Connect SDK does not export {0}")]
    MissingExport(&'static str),
    #[error("{function} returned {code}; a Razer-issued AppID is required")]
    Refused { function: &'static str, code: i32 },
}

/// Parse a GUID in the usual `{...}` or bare form.
pub fn parse_appid(text: &str) -> Result<RzAppId, String> {
    let trimmed = text.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = trimmed.split('-').collect();
    let expected = [8usize, 4, 4, 4, 12];
    if parts.len() != expected.len()
        || parts
            .iter()
            .zip(expected)
            .any(|(part, length)| part.len() != length)
    {
        return Err(
            "an AppID must be a 36-character GUID, e.g. {xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}"
                .into(),
        );
    }

    let hex_group = |text: &str| -> Result<u32, String> {
        u32::from_str_radix(text, 16).map_err(|_| format!("`{text}` is not hexadecimal"))
    };
    let data1 = hex_group(parts[0])?;
    let data2 = u16::try_from(hex_group(parts[1])?).map_err(|_| "GUID field 2 is too large")?;
    let data3 = u16::try_from(hex_group(parts[2])?).map_err(|_| "GUID field 3 is too large")?;

    // The tail is two groups of four bytes each.
    let tail: String = format!("{}{}", parts[3], parts[4]);
    let mut data4 = [0u8; 8];
    for (index, byte) in data4.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&tail[index * 2..index * 2 + 2], 16)
            .map_err(|_| "GUID tail is not hexadecimal".to_string())?;
    }

    Ok(RzAppId {
        data1,
        data2,
        data3,
        data4,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn razer_colour_packing_is_bgr_in_the_low_bytes() {
        let colors = ChromaLinkColors {
            zones: [0x0000_00ff, 0x0000_ff00, 0x00ff_0000, 0, 0],
        };
        let rgb = colors.to_rgb();
        assert_eq!(rgb[0], 0x00ff_0000, "Razer red becomes RGB red");
        assert_eq!(rgb[1], 0x0000_ff00, "Razer green becomes RGB green");
        assert_eq!(rgb[2], 0x0000_00ff, "Razer blue becomes RGB blue");
        assert!(!colors.is_dark());
    }

    #[test]
    fn an_all_zero_frame_is_dark() {
        assert!(ChromaLinkColors::default().is_dark());
    }

    #[test]
    fn appid_parsing_rejects_nonsense() {
        assert!(parse_appid("not-a-guid").is_err());
        assert!(parse_appid("00000000-0000-0000-0000-00000000000").is_err());
    }

    #[test]
    fn appid_parsing_keeps_the_bytes_in_order() {
        let guid = parse_appid("{01234567-89AB-CDEF-0123-456789ABCDEF}").unwrap();
        assert_eq!(guid.data1, 0x0123_4567);
        assert_eq!(guid.data2, 0x89ab);
        assert_eq!(guid.data3, 0xcdef);
        assert_eq!(guid.data4, [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
    }

    #[test]
    fn probing_exports_never_panics_without_the_sdk() {
        let exports = BroadcastReceiver::probe_exports();
        assert_eq!(exports.len(), 5);
    }
}
