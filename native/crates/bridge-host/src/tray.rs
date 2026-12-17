//! The tray icon.
//!
//! Win32 `Shell_NotifyIconW` on a hidden message window, because this lives in
//! the host rather than the WinUI app: the host keeps running after the window
//! is closed, so the icon has to belong to it.
//!
//! Ordinary clicks do **not** open a Win32 menu. They ask the app to show a
//! WinUI panel (see [`crate::ui`]), which is where the real controls live. The
//! small Win32 menu survives only as a fallback for the case where the app
//! cannot be started — otherwise a broken UI would leave the user with an icon
//! and no way to quit.

#![cfg(windows)]

use crate::notice::TrayNotice;
use crate::ui;
use std::sync::mpsc::Sender;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT,
    IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

use crate::worker::Command;

const TRAY_ID: u32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
/// `WM_POWERBROADCAST` and the resume events the tray forwards to the worker.
/// Handled here rather than in the worker because only a window receives the
/// broadcast; the worker's wall-clock gap detector remains as a fallback for
/// hosts running without a tray.
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMECRITICAL: usize = 0x0006;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const ID_OPEN: usize = 1001;
const ID_FALLBACK_QUIT: usize = 1003;
/// How often the tray reads the shared notice. One second is far finer than a
/// five-second write pause needs, and it does nothing until the text changes.
const NOTICE_TIMER: usize = 1;

/// What the tray needs from the rest of the process.
pub struct TrayHost {
    pub title: String,
    /// Normal tooltip; the write-pause notice is appended while it is set.
    pub tooltip: String,
    /// Written by the worker when writes pause or resume.
    pub notice: TrayNotice,
    pub commands: Sender<Command>,
}

struct TrayState {
    commands: Sender<Command>,
    tooltip: String,
    notice: TrayNotice,
    last_tip: String,
}

static mut TRAY_STATE: Option<*mut TrayState> = None;

fn state() -> Option<&'static mut TrayState> {
    // SAFETY: single-threaded message loop; the pointer is set before any
    // message can arrive and cleared on WM_DESTROY.
    unsafe { TRAY_STATE.and_then(|pointer| pointer.as_mut()) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_into(destination: &mut [u16], source: &str) {
    let encoded: Vec<u16> = source.encode_utf16().collect();
    let length = encoded.len().min(destination.len().saturating_sub(1));
    destination[..length].copy_from_slice(&encoded[..length]);
    destination[length] = 0;
}

/// The fallback menu, shown only when the app could not be launched.
fn show_fallback_menu(hwnd: HWND) {
    // SAFETY: menu handles are created and destroyed within the call.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, w!("Open ATK ChromaBridge"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_FALLBACK_QUIT, w!("Quit the bridge"));

        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        // Required so the menu dismisses when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => {
                    if !ui::show_main() {
                        tracing::warn!("the app could not be started");
                    }
                }
                WM_RBUTTONUP => {
                    if !ui::show_flyout() {
                        tracing::warn!("the app could not be started; showing the fallback menu");
                        show_fallback_menu(hwnd);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xffff;
            match id {
                ID_OPEN => {
                    ui::show_main();
                }
                ID_FALLBACK_QUIT => {
                    if let Some(state) = state() {
                        let (reply, _receiver) = tokio::sync::oneshot::channel();
                        let _ = state.commands.send(Command::Request {
                            request: bridge_core::Request::Shutdown,
                            reply,
                        });
                    }
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            match wparam.0 {
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL => {
                    if let Some(state) = state() {
                        let _ = state.commands.send(Command::Resume);
                    }
                    // TRUE means "handled", as documented for power broadcasts.
                    LRESULT(1)
                }
                _ => LRESULT(1),
            }
        }
        WM_TIMER => {
            if wparam.0 == NOTICE_TIMER {
                refresh_tooltip(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Base tooltip plus the write-pause notice, when there is one.
fn current_tooltip(base: &str, notice: Option<String>) -> String {
    match notice {
        Some(text) if !text.trim().is_empty() => format!("{base} — {text}"),
        _ => base.to_string(),
    }
}

/// Repaint the tooltip from the shared notice. Runs on the tray's timer; the
/// NIM_MODIFY call happens only when the text actually changed.
fn refresh_tooltip(hwnd: HWND) {
    let Some(state) = state() else {
        return;
    };
    let tip = current_tooltip(&state.tooltip, state.notice.get());
    if tip == state.last_tip {
        return;
    }
    state.last_tip = tip.clone();
    let data = notify_data(hwnd, &tip);
    // SAFETY: the icon was added on this thread and the data lives for the call.
    unsafe {
        if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
            tracing::warn!("Shell_NotifyIconW(NIM_MODIFY) failed; tooltip not updated");
        }
    }
}

fn notify_data(hwnd: HWND, tooltip: &str) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    // SAFETY: loading a shared icon by id; a null handle simply means no icon.
    unsafe {
        if let Ok(module) = GetModuleHandleW(None) {
            if let Ok(icon) = LoadIconW(Some(module.into()), PCWSTR(1 as *const u16)) {
                data.hIcon = icon;
            }
        }
        if data.hIcon.is_invalid() {
            if let Ok(icon) = LoadIconW(None, IDI_APPLICATION) {
                data.hIcon = icon;
            }
        }
    }
    copy_into(&mut data.szTip, tooltip);
    data
}

/// Run the tray message loop on the calling thread. Returns when the user quits.
pub fn run(host: TrayHost) -> windows::core::Result<()> {
    let tooltip = current_tooltip(&host.tooltip, host.notice.get());
    let state = Box::into_raw(Box::new(TrayState {
        commands: host.commands,
        tooltip: host.tooltip.clone(),
        notice: host.notice,
        last_tip: tooltip.clone(),
    }));
    // SAFETY: the pointer is stored for the lifetime of the message loop and
    // freed after it ends.
    unsafe {
        TRAY_STATE = Some(state);

        let module = GetModuleHandleW(None)?;
        let class_name = w!("ATKChromaBridgeTrayWindow");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            tracing::error!("RegisterClassW failed; the tray icon will not appear");
        }

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            PCWSTR(wide(&host.title).as_ptr()),
            WS_OVERLAPPED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(module.into()),
            None,
        )?;

        let data = notify_data(hwnd, &tooltip);
        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            tracing::warn!("Shell_NotifyIconW(NIM_ADD) failed; no tray icon");
        }
        if SetTimer(Some(hwnd), NOTICE_TIMER, 1000, None) == 0 {
            tracing::warn!("SetTimer failed; the tray tooltip will not show the write-pause notice");
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        let _ = DestroyWindow(hwnd);
        TRAY_STATE = None;
        drop(Box::from_raw(state));
    }
    Ok(())
}
