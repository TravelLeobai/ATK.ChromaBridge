//! A tiny shared snapshot the worker writes and the tray icon reads.
//!
//! The worker owns the Bridge and the tray owns the Win32 message loop, so the
//! two cannot call each other. The tray polls this slot on a timer and refreshes
//! its tooltip only when the text actually changes; the worker sets it at the
//! write-pause transition, never per frame.

use std::sync::{Arc, Mutex};

/// Tooltip suffix shown while writes are paused after repeated HID failures.
///
/// Kept short so the whole tooltip stays inside the 128-character
/// NOTIFYICONDATAW tip limit (copy_into truncates anything longer).
pub const WRITES_PAUSED_TIP: &str =
    "写入已暂停：另一个程序可能占用键盘 HID（如 ATK Hub），稍后自动重试 / writes paused: another application may hold the keyboard HID";

/// Text shared between the worker thread and the tray icon. None means "no
/// notice — show the normal tooltip".
#[derive(Clone, Default)]
pub struct TrayNotice {
    inner: Arc<Mutex<Option<String>>>,
}

impl TrayNotice {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the current notice. Cheap enough to call on every state change.
    pub fn set(&self, notice: Option<String>) {
        if let Ok(mut slot) = self.inner.lock() {
            *slot = notice;
        }
    }

    /// Read the current notice; None when there is nothing to report.
    pub fn get(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|slot| slot.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_set_by_the_worker_is_what_the_tray_reads() {
        let notice = TrayNotice::new();
        assert_eq!(notice.get(), None);
        notice.set(Some(WRITES_PAUSED_TIP.into()));
        assert_eq!(notice.get().as_deref(), Some(WRITES_PAUSED_TIP));
        notice.set(None);
        assert_eq!(notice.get(), None);
    }

    #[test]
    fn clones_share_the_same_slot() {
        let worker_side = TrayNotice::new();
        let tray_side = worker_side.clone();
        worker_side.set(Some(WRITES_PAUSED_TIP.into()));
        assert_eq!(tray_side.get().as_deref(), Some(WRITES_PAUSED_TIP));
    }
}
