//! The single-key restore transaction (B-line key calibration).
//!
//! One transaction, in order:
//!
//! 1. re-read the key's current colour **and** the whole-board lighting block;
//! 2. persist both to disk *before* any write, so a crash still leaves the
//!    original state recoverable;
//! 3. re-verify the open handle's device identity (VID/PID/usage/endpoint);
//! 4. write the test colour to that one key, exactly once
//!    (`03 96 4B [key, r, g, b]`);
//! 5. read it back and compare — register evidence, not visual evidence;
//! 6. hold for at most 5 s, watching for cancellation;
//! 7. restore the colour read in step 1, automatically, on *every* exit path
//!    after the write attempt — normal finish, user cancel, readback failure,
//!    any error;
//! 8. read back again and confirm the whole-board lighting block is unchanged.
//!
//! Hard boundaries enforced by construction: the only writes this module ever
//! issues are two `write_led` calls to the *same* key. It never writes the
//! board effect (`0x07`), other keys, or any magnet/keymap channel. If the
//! device disconnects and the restore cannot land, it reports
//! `restore_status = "incomplete"` — "恢复未完成" — instead of pretending.
//!
//! Register readback and physical illumination are reported separately:
//! `Per-key color configuration: VERIFIED` can coexist with
//! `Physical LED illumination: NOT VERIFIED`, because only a human looking at
//! the board can establish which physical LED key index 0 drives (the
//! key0 → Esc mapping is a hypothesis this calibration exists to test).

use atk_hid::error::TransportError;
use atk_hid::AtkSession;
use atk_protocol as proto;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The hold is capped at 5 s no matter what the caller asks for.
pub const MAX_HOLD: Duration = Duration::from_secs(5);

pub fn clamp_hold(requested: Duration) -> Duration {
    requested.min(MAX_HOLD)
}

pub struct RestoreParams {
    pub key: u8,
    pub test_color: proto::Rgb,
    pub hold: Duration,
    pub state_path: PathBuf,
    /// Whether a real device was present at selection time (provenance).
    pub device_present: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreReport {
    pub key: u8,
    pub original_color: Option<proto::Rgb>,
    pub original_color_hex: Option<String>,
    pub test_color: proto::Rgb,
    pub test_color_hex: String,
    pub hold_ms: u64,
    pub state_file: String,
    // phase outcomes
    pub pre_read_ok: bool,
    pub state_persisted: bool,
    pub identity_verified: bool,
    pub write_attempted: bool,
    pub write_ok: bool,
    pub readback_color: Option<proto::Rgb>,
    pub per_key_config_verified: bool,
    /// Always "NOT VERIFIED" from software: illumination needs human eyes.
    pub physical_led_illumination: &'static str,
    pub cancelled: bool,
    pub restore_attempted: bool,
    pub restore_write_ok: bool,
    pub restore_readback_color: Option<proto::Rgb>,
    pub restore_verified: bool,
    pub board_effect_before: Option<proto::LightConfig>,
    pub board_effect_after: Option<proto::LightConfig>,
    pub board_effect_unchanged: bool,
    /// "restored" | "incomplete" | "not-needed"
    pub restore_status: String,
    pub errors: Vec<String>,
}

impl RestoreReport {
    fn new(params: &RestoreParams, hold: Duration) -> Self {
        Self {
            key: params.key,
            original_color: None,
            original_color_hex: None,
            test_color: params.test_color,
            test_color_hex: hex(params.test_color),
            hold_ms: hold.as_millis() as u64,
            state_file: params.state_path.display().to_string(),
            pre_read_ok: false,
            state_persisted: false,
            identity_verified: false,
            write_attempted: false,
            write_ok: false,
            readback_color: None,
            per_key_config_verified: false,
            physical_led_illumination: "NOT VERIFIED",
            cancelled: false,
            restore_attempted: false,
            restore_write_ok: false,
            restore_readback_color: None,
            restore_verified: false,
            board_effect_before: None,
            board_effect_after: None,
            board_effect_unchanged: false,
            restore_status: "not-needed".into(),
            errors: Vec::new(),
        }
    }

    /// True only when the whole transaction closed cleanly: test write
    /// accepted, register readback matched, original colour restored and
    /// verified, board effect untouched. Cancellation with a verified restore
    /// still counts as a clean close.
    pub fn fully_ok(&self) -> bool {
        self.pre_read_ok
            && self.state_persisted
            && self.identity_verified
            && self.write_ok
            && self.per_key_config_verified
            && self.restore_verified
            && self.board_effect_unchanged
            && self.restore_status == "restored"
    }
}

fn hex(color: proto::Rgb) -> String {
    format!("{:06x}", color.to_u32())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_light_config(session: &mut AtkSession) -> Result<proto::LightConfig, TransportError> {
    let frame = proto::build_get_light_config()
        .map_err(|e| TransportError::Protocol(e.to_string()))?;
    let reply = session.exchange(&frame)?;
    Ok(proto::decode_light_config(&reply))
}

/// The pre-write state document: everything needed to restore by hand if the
/// process dies mid-transaction.
fn state_document(
    params: &RestoreParams,
    original: proto::Rgb,
    board_effect: &proto::LightConfig,
    info: &atk_hid::SessionInfo,
    hold: Duration,
) -> serde_json::Value {
    serde_json::json!({
        "schema": 1,
        "created_unix_ms": now_unix_ms(),
        "purpose": "single-key restore transaction: original state captured before the test write",
        "backend": if info.simulated { "simulator" } else { "real" },
        "simulated": info.simulated,
        "device_present": params.device_present,
        "vid": info.vendor_id,
        "pid": info.product_id,
        "firmware": info.firmware,
        "key": params.key,
        "original_color": { "r": original.r, "g": original.g, "b": original.b, "hex": hex(original) },
        "board_effect": board_effect,
        "test_color": { "r": params.test_color.r, "g": params.test_color.g, "b": params.test_color.b, "hex": hex(params.test_color) },
        "hold_ms": hold.as_millis() as u64,
    })
}

fn persist_json(path: &Path, document: &serde_json::Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let bytes = serde_json::to_vec_pretty(document)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Write-then-rename so a crash never leaves a half-written state file.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Run the transaction. `sleep` is injected so tests can drive the hold phase
/// (cancel, unplug) without waiting real seconds; the CLI passes
/// `std::thread::sleep`.
pub fn run_transaction(
    session: &mut AtkSession,
    params: &RestoreParams,
    cancel: &AtomicBool,
    mut sleep: impl FnMut(Duration),
) -> RestoreReport {
    let hold = clamp_hold(params.hold);
    let mut report = RestoreReport::new(params, hold);

    // 1. Re-read the key's current colour. Nothing is written unless this and
    //    the board-effect read both succeed.
    let original = match session.read_key_light(params.key) {
        Ok(color) => color,
        Err(error) => {
            report
                .errors
                .push(format!("pre-read of key {} colour failed: {error}", params.key));
            return report;
        }
    };
    report.original_color = Some(original);
    report.original_color_hex = Some(hex(original));
    report.pre_read_ok = true;

    // 2. Read the whole-board lighting block (read-only 0x08).
    let board_before = match read_light_config(session) {
        Ok(config) => config,
        Err(error) => {
            report
                .errors
                .push(format!("pre-read of the board lighting block failed: {error}"));
            return report;
        }
    };
    report.board_effect_before = Some(board_before);

    // 3. Persist before any write. If this fails, abort: no unrecoverable write.
    let document = state_document(params, original, &board_before, session.info(), hold);
    if let Err(error) = persist_json(&params.state_path, &document) {
        report
            .errors
            .push(format!("persisting original state failed: {error}"));
        return report;
    }
    report.state_persisted = true;

    // 4. Re-verify the handle's identity immediately before the write.
    if let Err(error) = session.verify_target() {
        report
            .errors
            .push(format!("pre-write identity check failed: {error}"));
        return report;
    }
    report.identity_verified = true;

    // 5. The one test write. Even a *failed* write may have landed (a timeout
    //    is ambiguous), so every path from here attempts the restore.
    report.write_attempted = true;
    match session.write_led(params.key, params.test_color) {
        Ok(()) => report.write_ok = true,
        Err(error) => report.errors.push(format!("test write failed: {error}")),
    }

    // 6. Read back the register.
    if report.write_ok {
        match session.read_key_light(params.key) {
            Ok(color) => {
                report.readback_color = Some(color);
                report.per_key_config_verified = color == params.test_color;
                if !report.per_key_config_verified {
                    report.errors.push(format!(
                        "readback #{} differs from the test colour #{}",
                        hex(color),
                        hex(params.test_color)
                    ));
                }
            }
            Err(error) => report
                .errors
                .push(format!("post-write readback failed: {error}")),
        }
    }

    // 7. Hold, capped at 5 s, cancellable in 50 ms slices.
    let mut remaining = hold;
    while !remaining.is_zero() {
        if cancel.load(Ordering::SeqCst) {
            report.cancelled = true;
            break;
        }
        let chunk = remaining.min(Duration::from_millis(50));
        sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }

    // 8. Best-effort restore on every exit path after the write attempt.
    attempt_restore(session, params, &mut report, &board_before);

    // 9. Append the outcome to the state file (best effort; the pre-write
    //    capture above is the durable artifact).
    if let Ok(existing) = std::fs::read_to_string(&params.state_path) {
        if let Ok(mut document) = serde_json::from_str::<serde_json::Value>(&existing) {
            if let Ok(result) = serde_json::to_value(&report) {
                document["result"] = result;
                document["finished_unix_ms"] = serde_json::json!(now_unix_ms());
                let _ = persist_json(&params.state_path, &document);
            }
        }
    }

    report
}

fn attempt_restore(
    session: &mut AtkSession,
    params: &RestoreParams,
    report: &mut RestoreReport,
    board_before: &proto::LightConfig,
) {
    report.restore_attempted = true;
    let Some(original) = report.original_color else {
        report.restore_status = "incomplete".into();
        report
            .errors
            .push("no original colour was recorded; cannot restore".into());
        return;
    };

    if let Err(error) = session.verify_target() {
        report
            .errors
            .push(format!("restore identity check failed: {error}"));
        report.restore_status = "incomplete".into();
        return;
    }

    match session.write_led(params.key, original) {
        Ok(()) => report.restore_write_ok = true,
        Err(error) => report.errors.push(format!("restore write failed: {error}")),
    }

    if report.restore_write_ok {
        match session.read_key_light(params.key) {
            Ok(color) => {
                report.restore_readback_color = Some(color);
                report.restore_verified = color == original;
                if !report.restore_verified {
                    report.errors.push(format!(
                        "restore readback #{} differs from the original #{}",
                        hex(color),
                        hex(original)
                    ));
                }
            }
            Err(error) => report
                .errors
                .push(format!("restore readback failed: {error}")),
        }
        match read_light_config(session) {
            Ok(after) => {
                report.board_effect_unchanged = after == *board_before;
                report.board_effect_after = Some(after);
                if !report.board_effect_unchanged {
                    report
                        .errors
                        .push("the board lighting block changed during the transaction".into());
                }
            }
            Err(error) => report.errors.push(format!(
                "post-transaction board-effect read failed: {error}"
            )),
        }
    }

    report.restore_status = if report.restore_write_ok
        && report.restore_verified
        && report.board_effect_unchanged
    {
        "restored".into()
    } else {
        "incomplete".into()
    };
}

// ---------------------------------------------------------------------------
// cancellation: Ctrl+C must trigger the restore, not kill the process
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub mod cancel {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::System::Console::SetConsoleCtrlHandler;

    pub static CANCELLED: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn on_ctrl(_ctrl_type: u32) -> windows::core::BOOL {
        CANCELLED.store(true, Ordering::SeqCst);
        // TRUE = handled: the process stays alive so the transaction can run
        // its restore phase instead of dying with the test colour on the key.
        windows::core::BOOL(1)
    }

    /// Install the console handler. Best effort: without a console (redirected
    /// I/O) installation can fail, and the transaction still runs.
    pub fn install() {
        // SAFETY: the handler only stores an atomic flag; it is a plain
        // extern "system" function with the documented signature.
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(on_ctrl), true);
        }
    }
}

#[cfg(not(windows))]
pub mod cancel {
    use std::sync::atomic::AtomicBool;
    pub static CANCELLED: AtomicBool = AtomicBool::new(false);
    pub fn install() {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use atk_hid::mock::{MockConfig, MockTransport};
    use atk_hid::transport::DeviceIdentity;
    use atk_hid::SessionInfo;
    use atk_protocol::SafetyPolicy;
    use device_models::{DeviceModel, BUILTIN_FUZZY63_V2};

    const KEY: u8 = 0;
    const TEST_COLOR: proto::Rgb = proto::Rgb::new(0, 0, 0x40);

    fn model() -> DeviceModel {
        DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap()
    }

    fn temp_state_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "atkbridge-restore-test-{}-{}",
            std::process::id(),
            name
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("restore-state.json")
    }

    fn params(state_path: PathBuf) -> RestoreParams {
        RestoreParams {
            key: KEY,
            test_color: TEST_COLOR,
            hold: Duration::from_millis(60),
            state_path,
            device_present: true,
        }
    }

    /// A session over the mock transport, labelled as the simulator.
    fn simulated_session() -> (AtkSession, atk_hid::mock::MockHandle) {
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            led_count: model().lighting.led_count as usize,
            ..Default::default()
        });
        let handle = mock.handle();
        let info = SessionInfo {
            product: Some("simulated".into()),
            simulated: true,
            ..Default::default()
        };
        (
            AtkSession::new(Box::new(mock), SafetyPolicy::default(), info),
            handle,
        )
    }

    /// A session over the mock transport labelled as a *real* board, with a
    /// matching live identity: exercises the same identity gate a real handle
    /// would, without any hardware.
    fn fake_real_session() -> (AtkSession, atk_hid::mock::MockHandle) {
        // A synthetic legacy board supporting per-key 0x4B. On Velota
        // 0x12a6 the indicator guard must reject this before the hold.
        const LEGACY_TEST_PID: u16 = 0xfefe;
        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            led_count: model().lighting.led_count as usize,
            ..Default::default()
        });
        mock.set_identity(DeviceIdentity {
            vendor_id: 0x373b,
            product_id: LEGACY_TEST_PID,
            usage_page: 0xff60,
            usage: 0x0061,
            output_report_len: 385,
        });
        let handle = mock.handle();
        let info = SessionInfo {
            vendor_id: 0x373b,
            product_id: LEGACY_TEST_PID,
            usage_page: 0xff60,
            usage: 0x0061,
            simulated: false,
            ..Default::default()
        };
        (
            AtkSession::new(Box::new(mock), SafetyPolicy::default(), info),
            handle,
        )
    }

    /// A shared log of every write frame handed to the transport, so a test
    /// can assert exactly which bytes the transaction sent.
    #[derive(Clone, Default)]
    struct FrameLog(std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

    struct RecordingTransport {
        inner: MockTransport,
        log: FrameLog,
    }

    impl atk_hid::transport::Transport for RecordingTransport {
        fn exchange(
            &mut self,
            frame: &[u8],
            timeout: Duration,
        ) -> Result<[u8; proto::ATK_FRAME_LENGTH], TransportError> {
            if matches!(
                frame.first(),
                Some(&proto::command::SET_KEYBOARD_VALUE)
                    | Some(&proto::command::LIGHTING_SET_VALUE)
                    | Some(&proto::command::TAP_DANCE_WRITE)
            ) {
                self.log.0.lock().unwrap().push(frame.to_vec());
            }
            self.inner.exchange(frame, timeout)
        }
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn reports_written(&self) -> u64 {
            self.inner.reports_written()
        }
        fn reports_read(&self) -> u64 {
            self.inner.reports_read()
        }
    }

    #[test]
    fn exactly_two_single_key_writes_and_no_board_effect_write() {
        let log = FrameLog::default();
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        let info = SessionInfo {
            simulated: true,
            ..Default::default()
        };
        let mut session = AtkSession::new(
            Box::new(RecordingTransport {
                inner: mock,
                log: log.clone(),
            }),
            SafetyPolicy::default(),
            info,
        );
        let path = temp_state_path("frames");
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {});
        assert!(report.fully_ok(), "errors: {:?}", report.errors);

        let frames = log.0.lock().unwrap().clone();
        assert_eq!(frames.len(), 2, "exactly one test write + one restore write");
        for frame in &frames {
            assert_eq!(frame[0], proto::command::SET_KEYBOARD_VALUE);
            assert_eq!(frame[1], proto::ATK_CUSTOM_ID);
            assert_eq!(frame[2], proto::channel::KEY_LIGHT);
            assert_eq!(frame[3], KEY, "no other key may be touched");
        }
        // test write payload: 03 96 4B 00 00 00 40
        assert_eq!(&frames[0][..7], &[0x03, 0x96, 0x4b, 0x00, 0x00, 0x00, 0x40]);
        // restore write payload: back to the original #000000
        assert_eq!(&frames[1][..7], &[0x03, 0x96, 0x4b, 0x00, 0x00, 0x00, 0x00]);
        assert!(
            !frames
                .iter()
                .any(|f| f[0] == proto::command::LIGHTING_SET_VALUE),
            "the board effect must never be written"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn happy_path_writes_once_restores_and_persists_state() {
        let (mut session, handle) = simulated_session();
        let path = temp_state_path("happy");
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {});

        assert!(report.fully_ok(), "errors: {:?}", report.errors);
        assert_eq!(report.original_color, Some(proto::Rgb::BLACK));
        assert_eq!(report.readback_color, Some(TEST_COLOR));
        assert!(report.per_key_config_verified);
        assert_eq!(report.physical_led_illumination, "NOT VERIFIED");
        assert_eq!(report.restore_status, "restored");
        assert!(report.restore_verified);
        assert!(report.board_effect_unchanged);
        assert!(!report.cancelled);

        // The board holds the original colour again.
        assert_eq!(handle.led_colors()[KEY as usize], [0, 0, 0]);

        // The state file exists and captured the original colour + board effect.
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["key"], KEY);
        assert_eq!(document["original_color"]["hex"], "000000");
        assert!(document["board_effect"]["effect"].is_number());
        assert_eq!(document["result"]["restore_status"], "restored");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_nonblack_original_colour_is_restored_exactly() {
        let (mut session, handle) = simulated_session();
        let original = proto::Rgb::new(0x12, 0x34, 0x56);
        session.write_led(KEY, original).unwrap();
        let path = temp_state_path("nonblack");
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {});
        assert!(report.fully_ok(), "errors: {:?}", report.errors);
        assert_eq!(report.original_color, Some(original));
        assert_eq!(report.restore_readback_color, Some(original));
        assert_eq!(handle.led_colors()[KEY as usize], [0x12, 0x34, 0x56]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn disconnect_during_hold_reports_restore_incomplete_and_never_simulates() {
        let (mut session, handle) = fake_real_session();
        let path = temp_state_path("unplug-hold");
        let cancel = AtomicBool::new(false);
        // The "sleep" pulls the plug: the device vanishes during the hold.
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {
            handle.set_connected(false);
        });
        assert!(report.write_ok);
        assert!(report.per_key_config_verified);
        assert!(!report.restore_verified);
        assert_eq!(report.restore_status, "incomplete");
        assert!(
            report.errors.iter().any(|e| e.contains("disconnected")),
            "errors: {:?}",
            report.errors
        );
        assert!(!report.fully_ok());
        // No silent switch to a simulator: the session is still the real one.
        assert!(!session.info().simulated);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn cancel_during_hold_still_restores() {
        let (mut session, handle) = simulated_session();
        let path = temp_state_path("cancel");
        let cancel = AtomicBool::new(false);
        let flag = &cancel;
        let report = run_transaction(&mut session, &params(path.clone()), flag, |_| {
            flag.store(true, Ordering::SeqCst);
        });
        assert!(report.cancelled);
        assert!(report.restore_verified);
        assert_eq!(report.restore_status, "restored");
        assert!(report.fully_ok(), "errors: {:?}", report.errors);
        assert_eq!(handle.led_colors()[KEY as usize], [0, 0, 0]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn identity_mismatch_aborts_before_any_write() {
        // The handle reports a different product id than the session opened.
        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        mock.set_identity(DeviceIdentity {
            vendor_id: 0x373b,
            product_id: 0x9999,
            usage_page: 0xff60,
            usage: 0x0061,
            output_report_len: 385,
        });
        let info = SessionInfo {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x0061,
            simulated: false,
            ..Default::default()
        };
        let mut session = AtkSession::new(Box::new(mock), SafetyPolicy::default(), info);
        let path = temp_state_path("identity");
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {});
        assert!(report.pre_read_ok);
        assert!(report.state_persisted);
        assert!(!report.identity_verified);
        assert!(!report.write_attempted);
        assert_eq!(report.restore_status, "not-needed");
        assert!(
            report.errors.iter().any(|e| e.contains("identity")),
            "errors: {:?}",
            report.errors
        );
        std::fs::remove_file(&path).ok();
    }

    /// A transport whose reads pass but whose first write reports the handle
    /// gone: the device vanished between the pre-reads and the write.
    struct WriteDisconnected {
        inner: MockTransport,
    }

    impl atk_hid::transport::Transport for WriteDisconnected {
        fn exchange(
            &mut self,
            frame: &[u8],
            timeout: Duration,
        ) -> Result<[u8; proto::ATK_FRAME_LENGTH], TransportError> {
            if frame.first() == Some(&proto::command::SET_KEYBOARD_VALUE) {
                return Err(TransportError::Disconnected(
                    "the handle died before the write".into(),
                ));
            }
            self.inner.exchange(frame, timeout)
        }
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn identity(&self) -> Option<DeviceIdentity> {
            Some(DeviceIdentity {
                vendor_id: 0x373b,
                product_id: 0x12a6,
                usage_page: 0xff60,
                usage: 0x0061,
                output_report_len: 385,
            })
        }
        fn reports_written(&self) -> u64 {
            self.inner.reports_written()
        }
        fn reports_read(&self) -> u64 {
            self.inner.reports_read()
        }
    }

    #[test]
    fn disconnect_before_the_write_sends_nothing_and_reports_incomplete() {
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        let info = SessionInfo {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x0061,
            simulated: false,
            ..Default::default()
        };
        let mut session = AtkSession::new(
            Box::new(WriteDisconnected { inner: mock }),
            SafetyPolicy::default(),
            info,
        );
        let path = temp_state_path("unplug-write");
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {});
        assert!(report.pre_read_ok);
        assert!(report.write_attempted);
        assert!(!report.write_ok);
        // The restore was attempted (a failed write may still have landed) and
        // could not land either: honest "incomplete", not a fake success.
        assert!(report.restore_attempted);
        assert_eq!(report.restore_status, "incomplete");
        assert!(!report.fully_ok());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_dead_device_at_start_aborts_without_writing() {
        let (mut session, handle) = simulated_session();
        handle.set_connected(false);
        let path = temp_state_path("dead-start");
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &params(path.clone()), &cancel, |_| {});
        assert!(!report.pre_read_ok);
        assert!(!report.write_attempted);
        assert_eq!(report.restore_status, "not-needed");
        assert!(!report.state_persisted);
    }

    #[test]
    fn the_hold_is_capped_at_five_seconds() {
        assert_eq!(
            clamp_hold(Duration::from_secs(60)),
            Duration::from_secs(5)
        );
        assert_eq!(
            clamp_hold(Duration::from_millis(100)),
            Duration::from_millis(100)
        );
        // And the transaction reports the capped value, not the request.
        let (mut session, _handle) = simulated_session();
        let path = temp_state_path("cap");
        let mut p = params(path.clone());
        p.hold = Duration::from_secs(60);
        let cancel = AtomicBool::new(false);
        let report = run_transaction(&mut session, &p, &cancel, |_| {});
        assert_eq!(report.hold_ms, 5000);
        std::fs::remove_file(&path).ok();
    }
}
