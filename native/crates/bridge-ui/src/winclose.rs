//! Close-to-tray: clicking the title-bar X hides the main window instead of
//! destroying it, so the UI process stays in the background with the tray icon
//! still there (the tray icon itself belongs to atkbridge-host).
//!
//! Implemented by subclassing the window procedure and eating `WM_SYSCOMMAND`
//! / `SC_CLOSE` (what the X button and Alt+F4 send). Programmatic destruction
//! (the reactor `exit()` path used by Quit) is not affected.

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

static HIDE_ON_CLOSE: AtomicBool = AtomicBool::new(true);
static ORIGINAL: AtomicIsize = AtomicIsize::new(0);

const GWLP_WNDPROC: i32 = -4;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_CLOSE: usize = 0xF060;
const SW_HIDE: i32 = 0;

#[link(name = "user32")]
extern "system" {
    fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, value: isize) -> isize;
    fn CallWindowProcW(
        proc_fn: isize,
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
}

pub fn set_hide_on_close(value: bool) {
    HIDE_ON_CLOSE.store(value, Ordering::Relaxed);
}

unsafe extern "system" fn window_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    if msg == WM_SYSCOMMAND
        && (wparam & 0xFFF0) == SC_CLOSE
        && HIDE_ON_CLOSE.load(Ordering::Relaxed)
    {
        ShowWindow(hwnd, SW_HIDE);
        return 0;
    }
    let original = ORIGINAL.load(Ordering::Relaxed);
    CallWindowProcW(original, hwnd, msg, wparam, lparam)
}

pub fn install(hwnd: *mut c_void) {
    if ORIGINAL.load(Ordering::Relaxed) != 0 {
        return;
    }
    // SAFETY: the window belongs to this process; the previous procedure is
    // stored and forwarded to.
    unsafe {
        let previous = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, window_proc as usize as isize);
        ORIGINAL.store(previous, Ordering::Relaxed);
    }
}
