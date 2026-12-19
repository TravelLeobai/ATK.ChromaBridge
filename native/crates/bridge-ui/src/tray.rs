//! The two session events the host's tray icon signals, and the app mutex.
//!
//! The tray icon lives in `atkbridge-host` (it outlives any window). Its clicks
//! are turned into `SetEvent` on these names; the UI process listens on the
//! same handles. Names are kept identical to the old C# app so a host built
//! before this rewrite still finds the UI.

#![cfg(windows)]

use std::ffi::c_void;

pub const SHOW_MAIN: &str = "Local\\ATK.ChromaBridge.ShowMain";
pub const SHOW_FLYOUT: &str = "Local\\ATK.ChromaBridge.ShowFlyout";
const APP_MUTEX: &str = "Local\\ATK.ChromaBridge.App";

const EVENT_MODIFY_STATE: u32 = 0x0002;
const ERROR_ALREADY_EXISTS: u32 = 183;

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(
        attributes: *mut c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(handle: *mut c_void) -> i32;
    fn WaitForMultipleObjects(
        count: u32,
        handles: *const *mut c_void,
        wait_all: i32,
        milliseconds: u32,
    ) -> u32;
    fn CreateMutexW(attributes: *mut c_void, initial_owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
}

fn wide(text: &str) -> Vec<u16> {
    let text = match crate::client::instance_id() {
        Some(id) => format!("{text}.{id}"),
        None => text.to_owned(),
    };
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    ShowMain,
    ShowFlyout,
}

/// The two `Local\` events, owned by this process for as long as it runs.
pub struct Events {
    show_main: *mut c_void,
    show_flyout: *mut c_void,
}

// SAFETY: kernel event handles are process-wide and thread-safe to wait on.
unsafe impl Send for Events {}
unsafe impl Sync for Events {}

impl Events {
    pub fn create() -> Events {
        let main = wide(SHOW_MAIN);
        let flyout = wide(SHOW_FLYOUT);
        // SAFETY: the names are NUL-terminated and outlive the call.
        unsafe {
            Events {
                show_main: CreateEventW(std::ptr::null_mut(), 0, 0, main.as_ptr()),
                show_flyout: CreateEventW(std::ptr::null_mut(), 0, 0, flyout.as_ptr()),
            }
        }
    }

    /// Wait up to `timeout_ms` for either event. `None` is the idle tick.
    pub fn wait(&self, timeout_ms: u32) -> Option<Signal> {
        let handles = [self.show_main, self.show_flyout];
        // SAFETY: both handles are valid for the lifetime of `Events`.
        let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
        match result {
            0 => Some(Signal::ShowMain),
            1 => Some(Signal::ShowFlyout),
            _ => None,
        }
    }
}

/// Set an event owned by the already-running application instance.
pub fn signal(name: &str) -> bool {
    let name = wide(name);
    // SAFETY: the name is NUL-terminated.
    unsafe {
        let handle = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
        if handle.is_null() {
            return false;
        }
        let ok = SetEvent(handle) != 0;
        // Intentionally not closing: the handle dies with the process anyway,
        // and this path only runs right before exit.
        ok
    }
}

/// `true` when this process is the first instance.
pub fn acquire_single_instance() -> bool {
    let name = wide(APP_MUTEX);
    // SAFETY: the mutex name is NUL-terminated; the handle is leaked on purpose
    // (it must live as long as the process for the guard to mean anything).
    unsafe {
        let handle = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
        handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS
    }
}
