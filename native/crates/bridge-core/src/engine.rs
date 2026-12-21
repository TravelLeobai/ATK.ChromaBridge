//! The bridge loop.
//!
//! One call to [`Bridge::tick`] is one attempt at one frame. The caller decides
//! how often to call it (the host uses a timer, the CLI a loop, a test a
//! manufactured clock). Nothing in here spawns a task, waits on a channel, or
//! owns a thread — which is what makes it testable without a keyboard, a
//! monitor, or a GPU.
//!
//! Frame accounting, in order:
//!
//! 1. *Is a frame due?* The scheduler answers, capped by what the device
//!    declared and by what the measured write cost allows.
//! 2. *Sample.* The source produces one colour per key.
//! 3. *Map.* Spatial regions and the dual-LED mode turn that into LEDs.
//! 4. *Process.* Brightness, saturation, gamma, dark boost, smoothing.
//! 5. *Publish.* The preview slot is overwritten; a stale preview is worthless.
//! 6. *Diff.* Only the LEDs that differ from the last acknowledged frame are
//!    written, and only up to the budget. The rest stay dirty for next time.

use crate::config::{LightingWeights, Settings, SourceKind};
use crate::connection::SessionProvider;
use crate::output::{OutputStrategy, WriteGate};
use crate::velota_output::{self, BoundedTestMode, BoundedTestState, BoundedTestStatus};
use crate::windows_transport::{ConnectionState, ErrorSeverity, ReconnectStateMachine};
use crate::sources::{
    OffSource, ScreenSource, Source, SourceError, SourceOutput, SourceStatus, StaticSource,
    TestPatternSource,
};
use atk_hid::{AtkSession, AtkStatus, SessionInfo};
use atk_protocol as proto;
use atk_protocol::{LightConfig, Rgb, SafetyPolicy};
use device_models::{DeviceModel, LedTopology, RealtimeLighting};
use lighting_engine::{
    ColorProcessor, DiffEncoder, DualLedMode, Frame, FrameLayout, LatestSlot, Mapper, Rgb8,
    Scheduler, SchedulerStats,
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// First retry delay after a lost handle. The backoff doubles from here up to
/// [`RECONNECT_MAX_DELAY`]; a hotplug usually returns within a second or two,
/// while a device left unplugged must not cost an enumeration per frame.
pub const RECONNECT_INITIAL_DELAY: Duration = Duration::from_millis(500);
/// Ceiling for the discovery retry backoff.
pub const RECONNECT_MAX_DELAY: Duration = Duration::from_secs(15);

/// Per-stage timing. Every number here is measured on this machine; none is a
/// target dressed up as a result.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub frames: u64,
    pub frames_with_writes: u64,
    pub leds_written: u64,
    pub leds_skipped: u64,
    pub source_errors: u64,
    pub write_errors: u64,
    /// Most recent sample cost, milliseconds.
    pub source_ms: f32,
    /// Most recent colour-processing cost, milliseconds.
    pub process_ms: f32,
    /// Most recent mapping cost, milliseconds.
    pub map_ms: f32,
    /// Most recent HID write cost for the whole frame, milliseconds.
    pub write_ms: f32,
    /// 95th percentile bridge latency: sample start to last accepted write.
    pub latency_p95_ms: f32,
    /// Frames per second actually achieved, over a one-second window.
    pub fps: f32,
    /// Frames the scheduler wanted but could not send within budget.
    pub dropped_frames: u64,
    /// Batch colour reports actually handed to the transport.
    ///
    /// Counted separately from : one report can carry a hundred
    /// LEDs, so conflating the two hides how much work the transport is doing.
    pub reports_sent: u64,
}

/// The reason reported while colour writes are paused after repeated failures.
///
/// The pause exists because another application (ATK Hub, for instance) can hold
/// the keyboard's HID handle: every write then fails, and hammering the handle
/// only burns CPU and fills the log.
pub const WRITE_PAUSE_REASON: &str =
    "writes paused after repeated failures — another application may be holding the keyboard";

/// Everything the UI needs in one object.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BridgeStatus {
    pub running: bool,
    pub simulated: bool,
    pub device_model: String,
    pub device_name: String,
    pub session: Option<SessionInfo>,
    pub connected: bool,
    pub source: Option<SourceStatus>,
    pub scheduler: Option<SchedulerStats>,
    pub metrics: Metrics,
    pub atk: Option<AtkStatus>,
    pub last_error: Option<String>,
    /// True while colour writes are paused after repeated HID failures. The
    /// most recent failure is in last_error. A paused bridge makes no write
    /// attempts until the pause expires, so this stays true across ticks.
    #[serde(default)]
    pub writes_paused: bool,
    /// Seconds left in the current write pause; 0 when writes are not paused.
    #[serde(default)]
    pub write_pause_remaining_secs: u64,
    pub preview_seq: u64,
    /// Whether the host starts with the user session. The host fills this in:
    /// it owns the Run key, because it is the process that must survive.
    pub autostart: bool,
    /// Where the device link currently is: connected, waiting, or retrying.
    #[serde(default)]
    pub connection_state: ConnectionState,
    /// Discovery attempts spent since the last successful open.
    #[serde(default)]
    pub reconnect_attempts: u32,
    /// Successful reopens after a lost handle (or a failed start-up open).
    #[serde(default)]
    pub recoveries: u64,
    /// Milliseconds until the next discovery attempt while disconnected.
    #[serde(default)]
    pub next_retry_ms: Option<u64>,
    /// Whether the current connected session passed read-only controller verification.
    #[serde(default)]
    pub controller_verified: bool,
    /// Human-readable result of the latest read-only verification on this session.
    #[serde(default)]
    pub verification_detail: Option<String>,
    /// Whether the write gate currently permits sending colour frames.
    #[serde(default)]
    pub write_permitted: bool,
    /// Blocking reason when `write_permitted` is false.
    #[serde(default)]
    pub write_block_reason: Option<String>,
    /// Current state of the user-triggered bounded hardware test (<= 5s).
    #[serde(default)]
    pub bounded_test: BoundedTestStatus,
    /// Live telemetry for the optional Home Assistant Mi Home color-light sink.
    #[serde(default)]
    pub ha_status: crate::ha_sink::HaStatus,
}

struct FpsWindow {
    started: Instant,
    frames: u32,
    value: f32,
}

impl FpsWindow {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            frames: 0,
            value: 0.0,
        }
    }

    fn tick(&mut self, now: Instant) {
        self.frames += 1;
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= Duration::from_secs(1) {
            self.value = self.frames as f32 / elapsed.as_secs_f32();
            self.frames = 0;
            self.started = now;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TickOutcome {
    /// Nothing was due.
    Idle,
    /// A frame was produced and sent.
    Sent { leds: usize },
    /// A frame was produced but the device took none of it.
    Deferred { reason: String },
    /// A frame was produced but there was no device to send it to.
    NoDevice,
    /// A frame was produced but the write gate does not permit sending it.
    ///
    /// Distinct from [`TickOutcome::Deferred`]: nothing was attempted, and no
    /// command reached the device. The reason names the missing capability.
    OutputDisabled { reason: String },
}

/// Which write-priority class an LED in the packed frame belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedClass {
    /// A key's upper light position (`Key::led_upper`): the LED that lights
    /// the key face and carries the main lighting.
    MainKey,
    /// A key's lower light position (`Key::led_lower`) — the accent pipe on a
    /// dual-LED board, which [`DualLedMode::Accent`] already treats as the
    /// decorative one — or any LED the model does not attribute to a key.
    Ambient,
}

/// Default classification, derived from the device model's LED map.
///
/// Assumption: a frame is plane-major, plane 0 carries the keys' `led_upper`
/// LEDs and plane 1 carries their `led_lower` LEDs (this is what
/// [`Mapper::apply`] writes). So:
///
/// * plane 0, LED owned by a key as its **upper** LED → [`LedClass::MainKey`];
/// * any LED on plane 1 (the lower/accent position) → [`LedClass::Ambient`];
/// * an LED no key claims at all → [`LedClass::Ambient`].
///
/// A single-plane board has no lower position, so every owned LED is a main
/// key LED. The classification deliberately uses the model's declaration
/// (`led_upper` / `led_lower`) rather than geometry: a board may carry accent
/// keys such as a light bar, and if it declares no LED position for them they
/// simply become ambient LEDs.
///
/// `leds_per_plane` is the frame's LED count per plane (the stride between
/// planes), `index` is the plane-major frame index a [`DiffEncoder`] reports.
pub fn classify_frame_led(model: &DeviceModel, leds_per_plane: usize, index: usize) -> LedClass {
    if leds_per_plane == 0 {
        return LedClass::Ambient;
    }
    let plane = index / leds_per_plane;
    let led = index % leds_per_plane;
    if plane != 0 {
        return LedClass::Ambient;
    }
    let single_plane = model.lighting.led_topology == LedTopology::Single;
    match u16::try_from(led).ok().and_then(|led| model.led_owner(led)) {
        // A single-LED key has no separate accent position, whichever field
        // the model used to record its one LED.
        Some((_, 0)) => LedClass::MainKey,
        Some(_) if single_plane => LedClass::MainKey,
        _ => LedClass::Ambient,
    }
}

/// Squared RGB distance from the last colour the device accepted.
fn squared_delta(new: [u8; 3], old: [u8; 3]) -> u32 {
    (0..3)
        .map(|c| {
            let d = i32::from(new[c]) - i32::from(old[c]);
            (d * d) as u32
        })
        .sum()
}

/// Rank dirty LEDs by `squared RGB change × class weight`, largest first.
///
/// Ties keep the lower frame index first so the same dirty set always produces
/// the same writes. `class_of` maps a frame index to its [`LedClass`].
fn rank_dirty(
    dirty: &[u16],
    pixels: &[[u8; 3]],
    previous: &[[u8; 3]],
    weights: &LightingWeights,
    class_of: impl Fn(usize) -> LedClass,
) -> Vec<u16> {
    let mut scored: Vec<(u16, f32)> = dirty
        .iter()
        .map(|&index| {
            let new = pixels.get(index as usize).copied().unwrap_or([0, 0, 0]);
            let old = previous.get(index as usize).copied().unwrap_or([0, 0, 0]);
            let weight = match class_of(index as usize) {
                LedClass::MainKey => weights.main_key_weight(),
                LedClass::Ambient => weights.ambient_weight(),
            };
            (index, squared_delta(new, old) as f32 * weight)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// One bridge: one device, one source, one scheduler.
pub struct Bridge {
    model: DeviceModel,
    settings: Settings,
    session: Option<AtkSession>,
    source: Box<dyn Source>,
    processor: ColorProcessor,
    mapper: Mapper,
    scheduler: Scheduler,
    diff: DiffEncoder,
    /// The validated LED layout this bridge was built for.
    layout: FrameLayout,
    /// What this device is allowed to be sent. Replaces the old assumption that
    /// every connected board accepts per-LED writes.
    gate: WriteGate,
    frame: Frame,
    preview: LatestSlot,
    seq: u64,
    metrics: Metrics,
    fps: FpsWindow,
    status_cache: Option<AtkStatus>,
    original_light: Option<LightConfig>,
    last_error: Option<String>,
    /// Consecutive failed colour writes; a few in a row pause writing rather
    /// than hammering a board another application is holding.
    write_failures: u32,
    write_pause_until: Option<Instant>,
    connected: bool,
    /// Frozen preview: used by "release" so the UI does not show a live frame
    /// that is no longer being applied.
    released: bool,
    /// How to obtain a fresh handle while disconnected. `None` for the
    /// simulator and for callers that open the session themselves.
    provider: Option<Box<dyn SessionProvider>>,
    /// Retry/backoff state for the HID session.
    link: ReconnectStateMachine,
    /// When the next discovery attempt is allowed; `None` means none scheduled.
    next_retry_at: Option<Instant>,
    /// Successful reopens, reported in the status.
    recoveries: u64,
    /// A system resume was observed; the next maintenance pass probes the
    /// session before trusting it.
    resume_probe_due: bool,
    /// True only after explicit read-only verification succeeded on the current session.
    verified_for_session: bool,
    verification_detail: Option<String>,
    /// VID/PID explicitly verified by the user in this host session; allows
    /// automatic read-only re-verification when the same board is replugged.
    trusted_vid_pid: Option<(u16, u16)>,
    /// User-triggered bounded test state (max 5s, never auto-resumes).
    bounded_test: BoundedTestState,
    /// Optional test override for Caps Lock state.
    caps_lock_override: Option<bool>,
    /// Asynchronous Home Assistant Mi Home color-light output sink.
    ha_sink: crate::ha_sink::HaSink,
}

impl Bridge {
    pub fn new(model: DeviceModel, settings: Settings) -> Self {
        // One validated layout, used by every buffer below. `led_count` on the
        // model is the total physical count; a frame holds `planes *
        // leds_per_plane`, which must equal it.
        let layout = FrameLayout::for_model(&model).unwrap_or_else(|problem| {
            tracing::error!(%problem, "the device model's LED layout does not add up");
            FrameLayout {
                planes: 1,
                leds_per_plane: model.lighting.led_count as usize,
                key_count: model.keys.len(),
            }
        });
        let planes = layout.planes;
        let led_count = layout.leds_per_plane;
        let source = make_source(&settings);
        let mapper = Mapper::new(&model);
        let scheduler = Scheduler::new(
            settings.lighting.target_fps,
            model.lighting.max_update_rate_hz.max(1) as u32,
        );
        let mut processor =
            ColorProcessor::new(settings.lighting.color.clone(), planes * led_count);
        processor.reset_history();

        let ha_sink = crate::ha_sink::HaSink::new(settings.ha.clone());
        Self {
            preview: LatestSlot::new(planes, led_count),
            diff: DiffEncoder::new(planes * led_count),
            layout,
            gate: WriteGate::default(),
            frame: Frame::for_layout(layout),
            model,
            settings,
            session: None,
            source,
            processor,
            mapper,
            scheduler,
            seq: 0,
            metrics: Metrics::default(),
            fps: FpsWindow::new(),
            status_cache: None,
            original_light: None,
            last_error: None,
            write_failures: 0,
            write_pause_until: None,
            connected: false,
            released: false,
            provider: None,
            link: ReconnectStateMachine::new(RECONNECT_INITIAL_DELAY, RECONNECT_MAX_DELAY),
            next_retry_at: None,
            recoveries: 0,
            resume_probe_due: false,
            verified_for_session: false,
            verification_detail: None,
            trusted_vid_pid: None,
            bounded_test: BoundedTestState::default(),
            caps_lock_override: None,
            ha_sink,
        }
    }

    /// The last raw report written to the device, for tests and diagnostics.
    pub fn last_report(&self) -> Option<Vec<u8>> {
        self.session.as_ref().and_then(|s| s.last_written_report())
    }

    /// The gate currently deciding the output strategy.
    pub fn write_gate(&self) -> &WriteGate {
        &self.gate
    }

    pub fn model(&self) -> &DeviceModel {
        &self.model
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn preview(&self) -> &LatestSlot {
        &self.preview
    }

    pub fn set_session(&mut self, session: Option<AtkSession>) {
        // A session only exists once a transport opened, so its presence is the
        // honest definition of "connected". The firmware read refines this
        // later; requiring it here would report a freshly opened board as
        // disconnected for the first frame.
        self.connected = session.is_some();
        self.verified_for_session = false;
        self.verification_detail = None;
        self.bounded_test.invalidate_on_disconnect();

        // The gate follows the transport, not the model's hopes. A simulated
        // board streams frames because there is nothing to break; a real board
        // only streams once its descriptor, endpoint size and volatility have
        // each been established, and none of that is true yet for a board that
        // has never been connected.
        self.gate = match session.as_ref() {
            None => WriteGate::default(),
            Some(session) if session.info().simulated => WriteGate::simulated(),
            Some(session) => WriteGate {
                // A product id list in the model is not proof the connected board
                // matched it; only a read-back would be, and that needs the board.
                identity_confirmed: self.model.identity.product_id_evidence
                    == device_models::Evidence::Measured,
                firmware_compatible: session.info().firmware.is_some(),
                firmware_read: session.info().firmware.is_some(),
                protocol_discovered: self.model.lighting.realtime == RealtimeLighting::Supported,
                // These three cannot be true until someone has actually written
                // to the board and read it back.
                descriptor_confirmed: false,
                endpoint_fits_frame: session.output_report_len() as usize
                    >= proto::rgb_stream::VENDOR_REPORT_BYTES,
                volatile_write_verified: false,
                realtime_verified: false,
                user_authorised: self.settings.lighting.enabled,
                bootloader: false,
                descriptor_read: false,
            },
        };

        let had_session = self.session.is_some();
        self.session = session;
        if self.session.is_some() {
            // Everything must be re-sent to a fresh handle. A fresh handle may
            // be the first one the other application is not holding, so the
            // failure streak and its pause do not carry over.
            self.diff.invalidate();
            self.released = false;
            self.write_failures = 0;
            self.write_pause_until = None;
            self.link.on_connected();
            self.next_retry_at = None;
            self.resume_probe_due = false;
        } else if had_session {
            // The caller dropped a live session. Reflect it in the link state;
            // the hotplug path schedules its own backoff afterwards.
            self.link.on_disconnected();
            if self.provider.is_some() && self.settings.device.auto_reconnect {
                self.next_retry_at = Some(Instant::now());
            }
        }
    }

    /// Install the strategy used to reopen the hardware after a lost handle.
    ///
    /// Called by the host for a hardware device. While no session is present
    /// the bridge will retry discovery on its own, backing off between
    /// attempts; each attempt runs on the thread that calls [`Bridge::tick`]
    /// (or [`Bridge::maintain_connection`]), so no extra thread owns a handle.
    pub fn install_session_provider(&mut self, provider: Box<dyn SessionProvider>) {
        self.provider = Some(provider);
        if self.session.is_none() {
            // Give the first background attempt a short delay rather than
            // enumerating on the very first loop iteration.
            self.next_retry_at = Some(Instant::now() + RECONNECT_INITIAL_DELAY);
        }
    }

    /// Record that an explicit open (for example at host start-up) failed.
    ///
    /// The bridge stays disconnected, reports the reason, and schedules the
    /// first background retry with the normal backoff.
    pub fn report_connection_failure(&mut self, now: Instant, reason: String) {
        if self.session.is_some() {
            self.note_device_lost(now, reason, false);
        } else {
            let delay = self.link.on_connect_failed();
            self.next_retry_at = Some(now + delay);
            self.last_error = Some(reason);
        }
    }

    /// Tell the bridge the system just resumed from sleep.
    ///
    /// The next maintenance pass probes the session (identity + a read-only
    /// protocol query). If the probe fails the handle is dropped and a fresh
    /// discovery/open/identify is attempted immediately; if the bridge was
    /// already disconnected, wake is a good moment to retry rather than wait
    /// out the backoff.
    pub fn on_system_resume(&mut self, now: Instant) {
        self.verified_for_session = false;
        self.verification_detail = None;
        self.bounded_test.stop("system resumed; bounded test stopped");
        if self.session.is_some() {
            self.gate.volatile_write_verified = false;
            self.gate.realtime_verified = false;
            self.gate.descriptor_confirmed = false;
            self.resume_probe_due = true;
        } else if self.provider.is_some() && self.settings.device.auto_reconnect {
            self.next_retry_at = Some(now);
        }
        // A write pause from before sleep says nothing about the new handle.
        self.write_pause_until = None;
        self.write_failures = 0;
    }

    /// Connection state for logs and status without cloning the whole status.
    pub fn connection_state(&self) -> ConnectionState {
        self.link.state()
    }

    /// True while a session is attached.
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// The last connection-level failure, if any.
    pub fn connection_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Drop the current session and schedule a fresh open.
    ///
    /// `immediate` is used after a failed resume probe: wake-up recovery should
    /// try at once (then back off if the device is still absent).
    fn note_device_lost(&mut self, now: Instant, reason: String, immediate: bool) {
        self.set_session(None);
        let delay = self
            .link
            .on_error(ErrorSeverity::Fatal)
            .unwrap_or(RECONNECT_INITIAL_DELAY);
        self.next_retry_at = Some(if immediate { now } else { now + delay });
        self.last_error = Some(reason);
        self.write_failures = 0;
        self.write_pause_until = None;
        self.resume_probe_due = false;
    }

    /// Maintain the device link: probe after resume, and retry discovery with
    /// backoff while disconnected. Safe to call every loop iteration.
    ///
    /// Returns `true` when this pass attached a new session.
    pub fn maintain_connection(&mut self, now: Instant) -> bool {
        if self.released {
            return false;
        }

        if self.resume_probe_due {
            self.resume_probe_due = false;
            let probe = match self.session.as_mut() {
                Some(session) => session.check_alive().map_err(|error| error.to_string()),
                None => Ok(()),
            };
            if let Err(error) = probe {
                self.note_device_lost(
                    now,
                    format!("the device handle did not survive a system resume: {error}"),
                    true,
                );
            }
        }

        if self.session.is_some() {
            return false;
        }
        if !self.settings.device.auto_reconnect || self.provider.is_none() {
            return false;
        }
        let due = self
            .next_retry_at
            .map(|at| now >= at)
            .unwrap_or(false);
        if !due {
            return false;
        }

        let result = match self.provider.as_mut() {
            Some(provider) => provider.reopen(),
            None => return false,
        };
        match result {
            Ok(session) => {
                // The provider already verified the handle; verify again at the
                // boundary so a provider that skipped it cannot open the gate
                // for the wrong collection.
                if let Err(error) = session.verify_target() {
                    let delay = self.link.on_connect_failed();
                    self.next_retry_at = Some(now + delay);
                    self.last_error =
                        Some(format!("reopened handle failed target verification: {error}"));
                    return false;
                }
                self.set_session(Some(session));
                // Refresh the block used for "release" on the new handle.
                self.capture_original_light();
                if let Some(trusted) = self.trusted_vid_pid {
                    let matches = self.session.as_ref().is_some_and(|s| {
                        !s.info().simulated
                            && (s.info().vendor_id, s.info().product_id) == trusted
                    });
                    if matches {
                        let _ = self.verify_device();
                    }
                }
                self.recoveries = self.recoveries.saturating_add(1);
                self.last_error = None;
                tracing::info!(
                    recoveries = self.recoveries,
                    "device session recovered"
                );
                true
            }
            Err(error) => {
                let delay = self.link.on_connect_failed();
                self.next_retry_at = Some(now + delay);
                self.last_error = Some(format!("device unavailable; will retry: {error}"));
                false
            }
        }
    }

    /// Read the board's own lighting block before taking over, so "release" can
    /// put it back.
    pub fn capture_original_light(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let status = session.read_status();
        self.status_cache = Some(status.clone());
        self.original_light = status.light;
    }

    /// Hand the board back to its own firmware effect.
    ///
    /// This restores the `0x41` block that was read at connect time. It cannot
    /// undo individual per-LED writes on a board that stores them, and it says
    /// so in the returned message rather than pretending otherwise.
    pub fn release(&mut self) -> Result<String, String> {
        self.bounded_test.stop("released device");
        self.trusted_vid_pid = None;
        let Some(session) = self.session.as_mut() else {
            return Err("no device".into());
        };
        self.released = true;
        match self.original_light {
            Some(config) => match session.write_light_config(&config) {
                Ok(()) => {
                    self.diff.invalidate();
                    Ok(format!(
                        "restored the board's own lighting block (effect {}, brightness {})",
                        config.effect, config.brightness
                    ))
                }
                Err(error) => Err(format!("restore failed: {error}")),
            },
            None => Err(
                "the board's lighting block was never read, so there is nothing to restore".into(),
            ),
        }
    }

    /// Apply new settings without dropping the device.
    pub fn apply_settings(&mut self, settings: Settings) {
        let source_changed = settings.source.kind != self.settings.source.kind;
        let fps_changed = settings.lighting.target_fps != self.settings.lighting.target_fps;

        self.settings = settings;

        if fps_changed {
            self.scheduler.set_target(self.settings.lighting.target_fps);
        }
        self.processor
            .set_settings(self.settings.lighting.color.clone());
        self.mapper
            .set_default_mode(self.settings.lighting.dual_led);
        self.gate.user_authorised = self.settings.lighting.enabled;
        self.ha_sink.update_config(self.settings.ha.clone());

        if source_changed {
            self.source = make_source(&self.settings);
            self.processor.reset_history();
            self.diff.invalidate();
        }

        if let Some(session) = self.session.as_mut() {
            let mut policy = session.policy().clone();
            policy.max_reports_per_second = safety_ceiling(&self.settings);
            policy.allow_unverified_writes = self.settings.general.experimental;
            session.set_policy(policy);
        }

        if let Some(provider) = self.provider.as_mut() {
            provider.update_settings(&self.settings);
        }
        // Switching auto-reconnect on while disconnected should not wait for
        // an unrelated event to schedule the first retry.
        if self.session.is_none()
            && self.provider.is_some()
            && self.settings.device.auto_reconnect
            && self.next_retry_at.is_none()
        {
            self.next_retry_at = Some(Instant::now());
        }
    }

    pub fn reload_source(&mut self) {
        self.source = make_source(&self.settings);
        self.processor.reset_history();
        self.diff.invalidate();
    }

    pub fn source_status(&self) -> SourceStatus {
        self.source.status()
    }

    fn is_velota_session(&self) -> bool {
        self.session.as_ref().is_some_and(|s| {
            !s.info().simulated
                && (self.model.id == "velota-fuzzy63-v2" || s.output_report_len() == 385)
        })
    }

    /// Read-only verification on the current attached session: verifies USB
    /// VID/PID/usage/report-length and queries protocol version without writing
    /// any lighting or persistent state. Required before enabling writes or
    /// starting a bounded test on real hardware.
    pub fn verify_device(&mut self) -> Result<String, String> {
        let is_velota = self.is_velota_session();
        let Some(session) = self.session.as_mut() else {
            return Err("no device connected".into());
        };
        if let Err(err) = session.verify_target() {
            self.verified_for_session = false;
            let msg = err.to_string();
            self.verification_detail = Some(msg.clone());
            return Err(msg);
        }
        if !session.info().simulated {
            if let Err(err) = session.check_alive() {
                self.verified_for_session = false;
                let msg = err.to_string();
                self.verification_detail = Some(msg.clone());
                return Err(msg);
            }
        }
        let report_len = session.output_report_len() as usize;
        let min_len = if is_velota && !session.info().simulated {
            385
        } else {
            proto::rgb_stream::VENDOR_REPORT_BYTES
        };
        if report_len < min_len {
            self.verified_for_session = false;
            let msg = format!(
                "output report length is {} bytes, need at least {} bytes",
                report_len, min_len
            );
            self.verification_detail = Some(msg.clone());
            return Err(msg);
        }

        self.verified_for_session = true;
        if !session.info().simulated {
            self.trusted_vid_pid = Some((session.info().vendor_id, session.info().product_id));
        }
        let msg = format!(
            "verified {:04x}:{:04x} (usage {:04x}:{:04x}, output {}B{})",
            session.info().vendor_id,
            session.info().product_id,
            session.info().usage_page,
            session.info().usage,
            report_len,
            if session.info().simulated { ", simulated" } else { "" }
        );
        self.verification_detail = Some(msg.clone());

        self.gate.identity_confirmed = true;
        self.gate.protocol_discovered = true;
        self.gate.descriptor_confirmed = true;
        self.gate.descriptor_read = true;
        self.gate.endpoint_fits_frame = true;
        self.gate.volatile_write_verified = true;
        self.gate.realtime_verified = true;
        self.gate.user_authorised = self.settings.lighting.enabled;
        Ok(msg)
    }

    /// Start a user-triggered bounded hardware write test (clamped to 100..5000 ms).
    /// Requires a verified current session and never auto-resumes on reconnect.
    pub fn start_bounded_test(
        &mut self,
        mode: BoundedTestMode,
        duration_ms: u64,
        now: Instant,
    ) -> Result<String, String> {
        if self.session.is_none() {
            return Err("no device connected".into());
        }
        if !self.verified_for_session {
            return Err("device is not verified; run read-only verification first".into());
        }
        let clamped = duration_ms.clamp(
            velota_output::MIN_BOUNDED_TEST_MS,
            velota_output::MAX_BOUNDED_TEST_MS,
        );
        self.bounded_test.start(mode, clamped, now);
        Ok(format!("started bounded {} test for {} ms", mode.as_str(), clamped))
    }

    /// Explicitly stop any active bounded test. The keyboard restores its own
    /// firmware lighting via its built-in temporary-RGB timeout.
    pub fn stop_bounded_test(&mut self, reason: &str) -> BoundedTestStatus {
        self.bounded_test.stop(reason);
        self.bounded_test.status(Instant::now())
    }

    /// Set a deterministic Caps Lock state for unit/fault-injection tests.
    pub fn set_caps_lock_override_for_test(&mut self, active: Option<bool>) {
        self.caps_lock_override = active;
    }

    fn send_report_batch(
        &mut self,
        reports: &[Vec<u8>],
        total_leds: usize,
        now: Instant,
        write_started: Instant,
    ) -> TickOutcome {
        let (sent, reports_sent, lost) = {
            let session = self.session.as_mut().expect("checked before the call");
            let mut reports_sent = 0u64;
            let mut lost: Option<String> = None;
            let mut all_ok = true;
            for bytes in reports {
                match session.write_color_report(&bytes[..]) {
                    Ok(()) => {
                        reports_sent += 1;
                        self.write_failures = 0;
                        self.write_pause_until = None;
                    }
                    Err(error) => {
                        all_ok = false;
                        self.metrics.write_errors += 1;
                        if error.is_device_gone() {
                            lost = Some(error.to_string());
                            break;
                        }
                        self.write_failures = self.write_failures.saturating_add(1);
                        if self.write_failures >= 3 {
                            self.write_pause_until =
                                Some(Instant::now() + std::time::Duration::from_secs(5));
                            self.last_error = Some(format!(
                                "board writes keep failing (another application may hold the keyboard): {error}"
                            ));
                        } else {
                            self.last_error =
                                Some(format!("batch colour write failed: {error}"));
                        }
                        break;
                    }
                }
            }
            let sent = if all_ok && reports_sent as usize == reports.len() {
                total_leds
            } else {
                0
            };
            (sent, reports_sent, lost)
        };

        self.metrics.write_ms = write_started.elapsed().as_secs_f32() * 1e3;
        self.metrics.leds_written += sent as u64;
        self.metrics.leds_skipped += total_leds.saturating_sub(sent) as u64;
        self.metrics.reports_sent += reports_sent;
        if let Some(reason) = lost {
            self.note_device_lost(
                now,
                format!("device lost while writing a colour frame: {reason}"),
                false,
            );
            return TickOutcome::NoDevice;
        }
        if sent > 0 {
            self.metrics.frames_with_writes += 1;
            self.diff.invalidate();
        }
        TickOutcome::Sent { leds: sent }
    }

    fn tick_bounded_test(&mut self, now: Instant) -> TickOutcome {
        if !self.bounded_test.check_deadline(now) {
            return TickOutcome::Idle;
        }
        if self.session.is_none() || self.released || !self.verified_for_session {
            self.bounded_test.stop("bounded test stopped: device unavailable");
            return TickOutcome::NoDevice;
        }
        if !self.bounded_test.should_write(now) {
            return TickOutcome::Idle;
        }
        let Some(mode) = self.bounded_test.mode() else {
            return TickOutcome::Idle;
        };
        let write_started = Instant::now();
        let (upper, lower) = velota_output::bounded_test_planes(mode, self.layout.key_count);
        let mut pixels = Vec::with_capacity(self.layout.color_count());
        pixels.extend_from_slice(&upper);
        if self.layout.planes >= 2 {
            pixels.extend_from_slice(&lower);
        }
        let caps = self
            .caps_lock_override
            .unwrap_or_else(velota_output::caps_lock_active);

        let reports: Vec<Vec<u8>> = if self.is_velota_session() {
            match velota_output::encode_velota_frame(&pixels, self.layout, caps) {
                Ok(pair) => pair.into_iter().collect(),
                Err(err) => {
                    self.bounded_test.stop(format!("bounded test encode failed: {err}"));
                    self.last_error = Some(err);
                    return TickOutcome::Sent { leds: 0 };
                }
            }
        } else {
            let report_bytes = self
                .session
                .as_ref()
                .map(|s| s.output_report_len() as usize)
                .unwrap_or(proto::rgb_stream::VENDOR_REPORT_BYTES);
            let mut interleaved = Vec::with_capacity(self.layout.color_count());
            for idx in 0..self.layout.key_count {
                interleaved.push(upper[idx]);
                if self.layout.planes >= 2 {
                    interleaved.push(lower[idx]);
                }
            }
            let frame = proto::rgb_stream::ColorFrame::stream(interleaved);
            let mut encoded = Vec::new();
            for part in frame.split(report_bytes) {
                match part.encode(report_bytes) {
                    Ok(bytes) => encoded.push(bytes),
                    Err(err) => {
                        self.bounded_test.stop(format!("bounded test encode failed: {err}"));
                        self.last_error = Some(err.to_string());
                        return TickOutcome::Sent { leds: 0 };
                    }
                }
            }
            encoded
        };

        self.bounded_test.mark_written(now);
        let outcome = self.send_report_batch(&reports, self.layout.color_count(), now, write_started);
        if matches!(outcome, TickOutcome::NoDevice) {
            self.bounded_test.invalidate_on_disconnect();
        }
        outcome
    }

    /// Encode and send the whole board as one batch colour report.
    ///
    /// Every LED in the frame comes from the same instant, so a wave or a
    /// gradient cannot shear across the board the way per-LED diffs do.
    fn send_full_frame(&mut self, now: Instant, write_started: Instant) -> TickOutcome {
        if let Some(until) = self.write_pause_until {
            if Instant::now() < until {
                return TickOutcome::Deferred {
                    reason: WRITE_PAUSE_REASON.into(),
                };
            }
        }
        let layout = self.layout;
        let pixels = self.frame.pixels();
        if pixels.len() < layout.color_count() {
            self.metrics.write_errors += 1;
            self.last_error = Some(format!(
                "frame holds {} colours, the layout says {}",
                pixels.len(),
                layout.color_count()
            ));
            return TickOutcome::Sent { leds: 0 };
        }

        if self.is_velota_session() {
            let caps = self
                .caps_lock_override
                .unwrap_or_else(velota_output::caps_lock_active);
            return match velota_output::encode_velota_frame_for_model(
                &self.frame,
                &self.model,
                caps,
                self.settings.lighting.color.lower_gain,
            ) {
                Ok(pair) => {
                    let reports: Vec<Vec<u8>> = pair.into_iter().collect();
                    self.send_report_batch(&reports, layout.color_count(), now, write_started)
                }
                Err(error) => {
                    self.metrics.write_errors += 1;
                    self.last_error = Some(format!("Velota frame encode failed: {error}"));
                    TickOutcome::Sent { leds: 0 }
                }
            };
        }

        let planes = layout.planes.max(1);
        let leds = layout.leds_per_plane;
        let mut colors: Vec<[u8; 3]> = Vec::with_capacity(layout.color_count());
        for led in 0..leds {
            for plane in 0..planes {
                if let Some(pixel) = pixels.get(plane * leds + led) {
                    colors.push(*pixel);
                }
            }
        }

        let report_bytes = self
            .session
            .as_ref()
            .map(|session| session.output_report_len() as usize)
            .unwrap_or(proto::rgb_stream::VENDOR_REPORT_BYTES);

        let frame = proto::rgb_stream::ColorFrame::stream(colors);
        let mut encoded = Vec::new();
        for part in frame.split(report_bytes) {
            match part.encode(report_bytes) {
                Ok(bytes) => encoded.push(bytes),
                Err(error) => {
                    self.metrics.write_errors += 1;
                    self.last_error = Some(format!("batch colour encode failed: {error}"));
                    return TickOutcome::Sent { leds: 0 };
                }
            }
        }
        self.send_report_batch(&encoded, layout.color_count(), now, write_started)
    }

    /// Whether colour writes are currently paused after repeated failures.
    pub fn writes_paused(&self) -> bool {
        self.write_pause_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Whole seconds left in the current write pause, rounded up so a pause
    /// that has just begun reads "5" rather than "4".
    pub fn write_pause_remaining_secs(&self) -> u64 {
        match self.write_pause_until {
            Some(until) => {
                let remaining = until.saturating_duration_since(Instant::now());
                let millis = remaining.as_millis() as u64;
                millis.div_ceil(1000)
            }
            None => 0,
        }
    }

    pub fn status(&self) -> BridgeStatus {
        BridgeStatus {
            running: !self.released,
            simulated: self.settings.device.is_simulated(),
            device_model: self.model.id.clone(),
            device_name: self.model.display_name.clone(),
            session: self.session.as_ref().map(|s| s.info().clone()),
            connected: self.connected,
            source: Some(self.source.status()),
            scheduler: Some(self.scheduler.stats()),
            metrics: self.metrics.clone(),
            atk: self.status_cache.clone(),
            last_error: self.last_error.clone(),
            writes_paused: self.writes_paused(),
            write_pause_remaining_secs: self.write_pause_remaining_secs(),
            preview_seq: self.seq,
            autostart: false,
            connection_state: self.link.state(),
            reconnect_attempts: self.link.attempt(),
            recoveries: self.recoveries,
            next_retry_ms: self.next_retry_at.map(|at| {
                at.saturating_duration_since(Instant::now()).as_millis() as u64
            }),
            controller_verified: self.verified_for_session,
            verification_detail: self.verification_detail.clone(),
            write_permitted: self.gate.allows_realtime() || self.gate.allows_continuous_diff(),
            write_block_reason: self.gate.blocking_reason(),
            bounded_test: self.bounded_test.status(Instant::now()),
            ha_status: self.ha_sink.status(),
        }
    }

    pub fn scheduler(&self) -> &Scheduler {
        &self.scheduler
    }

    pub fn session_stats(&self) -> Option<atk_hid::SessionStats> {
        self.session.as_ref().map(|s| s.stats().clone())
    }

    /// Run one frame if it is due.
    pub fn tick(&mut self, now: Instant) -> TickOutcome {
        if self.bounded_test.is_active() {
            return self.tick_bounded_test(now);
        }
        if !self.settings.lighting.enabled || self.released {
            return TickOutcome::Idle;
        }
        // Connection upkeep is independent of the frame schedule: a resume
        // probe or a due discovery retry may run on a tick where no frame is
        // scheduled, and the recovered session must be ready for the next one.
        self.maintain_connection(now);
        if !self.scheduler.is_due(now) {
            return TickOutcome::Idle;
        }

        self.seq += 1;
        self.fps.tick(now);

        // --- 1. sample -----------------------------------------------------
        let sample_started = Instant::now();
        let output = match self.source.sample(
            &self.model,
            &self.settings.source.mapping,
            self.settings.lighting.dual_led,
            now,
        ) {
            Ok(output) => output,
            Err(error) => {
                self.metrics.source_errors += 1;
                self.last_error = Some(error.to_string());
                return TickOutcome::Deferred {
                    reason: source_error_text(&error),
                };
            }
        };
        let sample_ms = sample_started.elapsed().as_secs_f32() * 1e3;
        self.metrics.source_ms = sample_ms;

        // --- 2. map --------------------------------------------------------
        let map_started = Instant::now();
        self.mapper.apply(
            &mut self.frame,
            &self.model,
            &output.per_key,
            output.bands.as_deref(),
        );
        self.metrics.map_ms = map_started.elapsed().as_secs_f32() * 1e3;

        // --- 3. colour -----------------------------------------------------
        let process_started = Instant::now();
        self.processor.process(&mut self.frame);
        self.metrics.process_ms = process_started.elapsed().as_secs_f32() * 1e3;

        // --- 3b. optional Home Assistant Mi Home sink (non-blocking) ------
        if self.settings.ha.enabled {
            let pixels = self.frame.pixels();
            let upper_keys: Vec<[u8; 3]> = self
                .model
                .keys
                .iter()
                .filter_map(|k| k.led_upper.and_then(|led| pixels.get(led as usize).copied()))
                .collect();
            let rgb = crate::ha_sink::sample_zone_rgb(&upper_keys, &self.settings.ha.zone);
            self.ha_sink.submit_rgb(rgb);
        }

        // --- 4. publish the preview ---------------------------------------
        let preview_frame = self.frame.clone();
        self.preview.publish(self.seq, |slot| {
            slot.reshape(preview_frame.planes(), preview_frame.led_count());
            slot.pixels_mut().copy_from_slice(preview_frame.pixels());
        });
        self.metrics.frames += 1;

        // --- 5. send -------------------------------------------------------
        if self.session.is_none() {
            self.metrics.leds_skipped += self.frame.led_count() as u64 * self.frame.planes() as u64;
            return TickOutcome::NoDevice;
        }

        let write_started = Instant::now();

        // Whole frames when the gate allows it; per-LED diffs otherwise. The
        // gate is re-read every frame because a device can lose a capability
        // (firmware reflash, endpoint renegotiation) while it is connected.
        if self.gate.strategy() == OutputStrategy::FullFrameStream {
            return self.send_full_frame(now, write_started);
        }

        // Falling back to per-LED writes is only allowed when a *static* write is
        // itself permitted. An unverified board must not be written to just
        // because the batch path is unavailable: those are two different claims,
        // and conflating them would turn "we could not stream" into "we will
        // hammer the board with per-key configuration writes".
        if !self.gate.allows_continuous_diff() {
            let reason = self
                .gate
                .blocking_reason()
                .unwrap_or_else(|| "the write gate is closed".into());
            self.metrics.leds_skipped += self.frame.color_count() as u64;
            self.metrics.write_ms = write_started.elapsed().as_secs_f32() * 1e3;
            return TickOutcome::OutputDisabled { reason };
        }

        let budget = self.settings.lighting.write_budget.max(1);
        let dirty: Vec<u16> = if self.settings.lighting.full_frame {
            (0..self.frame.pixels().len() as u16).collect()
        } else {
            self.diff.diff(&self.frame).to_vec()
        };

        if dirty.is_empty() {
            self.metrics.write_ms = write_started.elapsed().as_secs_f32() * 1e3;
            return TickOutcome::Sent { leds: 0 };
        }

        // Under a tight budget the most visible changes go first: rank the dirty
        // LEDs by squared RGB distance from what the device last accepted (a
        // cheap ΔE proxy) times the LED class's weight, so a main-key change
        // outranks an equally large ambient/accent change. Biggest score first.
        let leds_per_plane = self.frame.led_count();
        let previous = self.diff.previous();
        let pixels = self.frame.pixels();
        let model = &self.model;
        let ranked = rank_dirty(
            &dirty,
            pixels,
            previous,
            &self.settings.lighting.weights,
            |index| classify_frame_led(model, leds_per_plane, index),
        );
        let writes: Vec<(u16, Rgb)> = ranked
            .iter()
            .take(budget)
            .map(|index| {
                let color = self.frame.pixels()[*index as usize];
                (*index, Rgb::new(color[0], color[1], color[2]))
            })
            .collect();

        let mut accepted: Vec<u16> = Vec::with_capacity(writes.len());
        let mut lost: Option<String> = None;
        {
            let session = self.session.as_mut().expect("checked above");
            for (led, color) in &writes {
                // The protocol addresses an LED by a byte; anything larger cannot
                // be expressed and is a modelling error worth surfacing.
                if *led > u8::MAX as u16 {
                    continue;
                }
                match session.write_led(*led as u8, *color) {
                    Ok(()) => accepted.push(*led),
                    Err(error) => {
                        self.metrics.write_errors += 1;
                        if error.is_device_gone() {
                            // Stop the frame and drop the handle; the retry
                            // scheduler will re-discover the board.
                            lost = Some(error.to_string());
                        } else {
                            self.last_error =
                                Some(format!("LED write failed: {error}"));
                        }
                        break;
                    }
                }
            }
        }

        self.diff.commit(&self.frame, &accepted);
        let elapsed = write_started.elapsed();
        self.metrics.write_ms = elapsed.as_secs_f32() * 1e3;
        self.metrics.leds_written += accepted.len() as u64;
        self.metrics.leds_skipped += (writes.len() - accepted.len()) as u64;
        if !accepted.is_empty() {
            self.metrics.frames_with_writes += 1;
            self.scheduler.record_write(elapsed);
        }
        if writes.len() < dirty.len() {
            self.metrics.dropped_frames += 1;
        }

        if let Some(reason) = lost {
            self.note_device_lost(
                now,
                format!("device lost while writing LEDs: {reason}"),
                false,
            );
            return TickOutcome::NoDevice;
        }

        if accepted.is_empty() {
            return TickOutcome::Deferred {
                reason: "the device accepted no LED writes".into(),
            };
        }
        TickOutcome::Sent {
            leds: accepted.len(),
        }
    }

    /// Update the cached status block. Called on connect and on demand, never
    /// per frame: it is six round trips.
    pub fn refresh_status(&mut self) {
        let probe = match self.session.as_mut() {
            Some(session) => match session.check_alive() {
                Ok(()) => Ok(Some(session.read_status())),
                Err(error) => Err(error.to_string()),
            },
            None => Ok(None),
        };
        match probe {
            Ok(status) => {
                if status.is_some() {
                    self.status_cache = status;
                }
            }
            Err(error) => {
                // A status refresh is also a liveness check: if the handle no
                // longer answers, say so before showing a stale cache.
                self.note_device_lost(
                    Instant::now(),
                    format!("the device stopped answering while reading its status: {error}"),
                    false,
                );
            }
        }
    }

    /// Fold the scheduler's percentiles into the reported metrics once per
    /// second, so the UI reads a stable number.
    pub fn refresh_metrics(&mut self) {
        if let Some(p95) = self.scheduler.latency_p95_ms() {
            self.metrics.latency_p95_ms = p95;
        }
        self.metrics.fps = self.fps.value;
    }
}

fn source_error_text(error: &SourceError) -> String {
    match error {
        SourceError::Unavailable(text) | SourceError::Failed(text) => text.clone(),
    }
}

/// The report-rate ceiling the policy should use.
///
/// The declared write budget per frame times the frame rate is the honest
/// number: asking for more than that only produces refusals.
fn safety_ceiling(settings: &Settings) -> u32 {
    let per_frame = settings.lighting.write_budget.max(1) as u32;
    (per_frame * settings.lighting.target_fps.hz()).clamp(1, 4000)
}

/// Build the source the settings ask for.
///
/// The screen source is created lazily and never pretends to be available: if
/// the sampler cannot start, the bridge reports it and the UI says so.
pub fn make_source(settings: &Settings) -> Box<dyn Source> {
    match settings.source.kind {
        SourceKind::Off => Box::new(OffSource::new()),
        SourceKind::Static => Box::new(StaticSource::new(Rgb8::new(
            ((settings.source.static_color >> 16) & 0xff) as u8,
            ((settings.source.static_color >> 8) & 0xff) as u8,
            (settings.source.static_color & 0xff) as u8,
        ))),
        SourceKind::TestPattern => Box::new(TestPatternSource::new()),
        SourceKind::Screen => Box::new(ScreenSource::new(
            capture_backend::open_default_sampler(settings.source.monitor),
            settings.source.stale_after_ms,
        )),
        SourceKind::Chroma => Box::new(ChromaSource::new()),
        // Until the Windows device transport exists there is no way to open the
        // driver interface, so this reports itself unavailable rather than
        // quietly substituting the mock: a mock that looks like a driver is how
        // "Chroma is working" gets claimed without Chroma running.
        SourceKind::UsbLampArray => Box::new(crate::usb_lamp::UsbLamp::new()),
        SourceKind::LampArray => {
            // Try the real device first. If it is not there, say so with the
            // reason the operating system gave - never substitute the mock.
            match crate::windows_transport::WindowsDriverClient::connect() {
                Ok(client) => Box::new(crate::sources::LampArrayFrames::new(Box::new(client)).with_reconnect()),
                Err(error) => Box::new(
                    crate::sources::LampArrayFrames::new(Box::new(
                        crate::driver_ipc::UnavailableDriverClient::with_reason(format!(
                            "the virtual LampArray driver is not available: {error}"
                        )),
                    ))
                    .with_reconnect(),
                ),
            }
        }
        SourceKind::LampArrayMock => Box::new(crate::sources::LampArrayFrames::mock()),
        SourceKind::Replay => Box::new(crate::sources::ReplaySource::new(settings.source.replay_path.clone())),
    }
}

/// How long a previously valid Chroma frame may be held after a failed or
/// rejected read. Within this window the last known frame keeps being returned
/// so a service restart does not blink the board; after it the source reports
/// an error and the engine stops writing, leaving the board on its last frame.
const CHROMA_HOLD_MS: u64 = 1_000;

type ChromaReadFn = Box<
    dyn FnMut() -> Result<
            (
                chroma_backend::RazerMatrix,
                chroma_backend::shm::Probe,
                chroma_backend::ring::ColourEncoding,
            ),
            chroma_backend::shm::ShmError,
        > + Send,
>;

/// Chroma as a colour source.
///
/// Reads the Chroma 4.x keyboard ring through the chroma backend, then maps
/// Razer's 6x22 grid onto this board's keys by normalised position. The grid has
/// many unused cells, so each key averages the occupied cells near its position
/// and falls back to the whole-board average when its neighbourhood is empty —
/// otherwise a sparse matrix would punch black holes in the keyboard.
///
/// Two caveats are carried in the status rather than hidden:
///
/// * the ring holds what *applications asked the service to render*, not
///   Synapse's own composite;
/// * the geometry is reverse-engineered, so the positional mapping is an
///   approximation and the UI says so.
pub struct ChromaSource {
    reader: ChromaReadFn,
    samples: u64,
    errors: u64,
    available: bool,
    reason: Option<String>,
    detail: String,
    last_ms: f32,
    last_colors: Vec<Rgb8>,
    last_matrix_was_uniform: bool,
    /// Tick of the last frame accepted. A lower tick means the service was
    /// restarted or the ring was rewritten; one such read is refused so a
    /// backwards sequence can never be mistaken for a new frame.
    last_tick: Option<u64>,
    /// When the last valid frame was accepted, for the hold window.
    last_good_at: Option<Instant>,
    hold_for: Duration,
}

impl ChromaSource {
    pub fn new() -> Self {
        let mut source = Self::base(Box::new(|| {
            chroma_backend::shm::read_keyboard_with_encoding()
        }));
        // Probe once so the first status the UI sees already carries the
        // real reason. The sample path still retries: a service that starts
        // after the bridge does must be picked up without restarting.
        match chroma_backend::shm::probe_keyboard() {
            Ok(probe) => {
                source.detail = format!(
                    "{} ring: {} bytes, head {}, tick {}",
                    probe.layout, probe.section_size, probe.head, probe.newest_tick
                );
            }
            Err(error) => {
                source.available = false;
                source.reason = Some(format!(
                    "Razer Chroma shared memory is unavailable: {error}"
                ));
                source.detail = source.reason.clone().unwrap_or_default();
            }
        }
        source
    }

    fn base(reader: ChromaReadFn) -> Self {
        Self {
            reader,
            samples: 0,
            errors: 0,
            available: true,
            reason: None,
            detail: String::new(),
            last_ms: 0.0,
            last_colors: Vec::new(),
            last_matrix_was_uniform: false,
            last_tick: None,
            last_good_at: None,
            hold_for: Duration::from_millis(CHROMA_HOLD_MS),
        }
    }

    #[cfg(test)]
    fn with_reader(reader: ChromaReadFn) -> Self {
        Self::base(reader)
    }

    /// Mark the latest read unusable. The reason is recorded immediately, so
    /// the UI cannot mistake a held frame for a healthy source.
    fn fail_and_hold(
        &mut self,
        model: &DeviceModel,
        now: Instant,
        reason: &str,
    ) -> Result<SourceOutput, SourceError> {
        self.errors += 1;
        self.available = false;
        self.reason = Some(reason.to_string());
        self.detail = reason.to_string();
        if !self.last_colors.is_empty() && self.last_colors.len() == model.keys.len() {
            if let Some(at) = self.last_good_at {
                if now.saturating_duration_since(at) <= self.hold_for {
                    self.detail = format!("holding the last valid Chroma frame after: {reason}");
                    return Ok(SourceOutput {
                        per_key: self.last_colors.clone(),
                        bands: None,
                        detail: self.detail.clone(),
                    });
                }
            }
        }
        Err(SourceError::Unavailable(reason.to_string()))
    }

    /// Map a Razer 6x22 grid onto the board.
    ///
    /// Normalised coordinates: a key centred at (x, y) on a width_u x 5 board
    /// lands at (u, v); that becomes a fractional Razer cell, and the key takes
    /// the average of every occupied cell within one row and two columns of it.
    pub fn map_matrix(matrix: &chroma_backend::RazerMatrix, model: &DeviceModel) -> Vec<Rgb8> {
        let avg = average_matrix(matrix);
        let width = model.identity.width_u.max(1.0);
        let height = 5.0f32;

        model
            .keys
            .iter()
            .map(|key| {
                let u = ((key.x + key.w / 2.0) / width).clamp(0.0, 0.999);
                let v = ((key.y + key.h / 2.0) / height).clamp(0.0, 0.999);
                let row = (v * matrix.rows as f32) as isize;
                let col = (u * matrix.cols as f32) as isize;

                let mut sum = [0u32; 3];
                let mut count = 0u32;
                for dr in -1..=1isize {
                    for dc in -2..=2isize {
                        let r = row + dr;
                        let c = col + dc;
                        if r < 0 || c < 0 || r >= matrix.rows as isize || c >= matrix.cols as isize
                        {
                            continue;
                        }
                        let color = matrix.to_rgb(r as usize, c as usize);
                        if color == 0 {
                            continue;
                        }
                        sum[0] += (color >> 16) & 0xff;
                        sum[1] += (color >> 8) & 0xff;
                        sum[2] += color & 0xff;
                        count += 1;
                    }
                }
                if count == 0 {
                    return avg;
                }
                Rgb8::new(
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                )
            })
            .collect()
    }
}

fn average_matrix(matrix: &chroma_backend::RazerMatrix) -> Rgb8 {
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for row in 0..matrix.rows {
        for col in 0..matrix.cols {
            let color = matrix.to_rgb(row, col);
            if color == 0 {
                continue;
            }
            sum[0] += ((color >> 16) & 0xff) as u64;
            sum[1] += ((color >> 8) & 0xff) as u64;
            sum[2] += (color & 0xff) as u64;
            count += 1;
        }
    }
    if count == 0 {
        return Rgb8::BLACK;
    }
    Rgb8::new(
        (sum[0] / count) as u8,
        (sum[1] / count) as u8,
        (sum[2] / count) as u8,
    )
}

impl Default for ChromaSource {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for ChromaSource {
    fn name(&self) -> &str {
        "Razer Chroma"
    }

    fn sample(
        &mut self,
        model: &DeviceModel,
        _mapping: &lighting_engine::SpatialMapping,
        _dual_led: DualLedMode,
        now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        let started = Instant::now();
        self.samples += 1;

        // Always attempt a read, even when the last result was unavailable: a
        // Synapse service that starts later must be picked up without
        // restarting the bridge.
        match (self.reader)() {
            Ok((_matrix, _probe, chroma_backend::ring::ColourEncoding::Obfuscated)) => {
                // The ring has the known structure, but what it holds is
                // ciphertext. Painting it would be confidently wrong.
                self.fail_and_hold(
                    model,
                    now,
                    "the Chroma ring is obfuscated and no keystream is loaded",
                )
            }
            Ok((matrix, probe, _encoding)) => {
                if let Some(previous) = self.last_tick {
                    if probe.newest_tick < previous {
                        // Adopt the new baseline so a restarted service can
                        // recover, but refuse this frame: a backwards tick is
                        // not a new frame and must not repaint the board.
                        self.last_tick = Some(probe.newest_tick);
                        let reason = format!(
                            "Chroma frame tick went backwards ({previous} -> {}); waiting for a stable frame",
                            probe.newest_tick
                        );
                        return self.fail_and_hold(model, now, &reason);
                    }
                }

                // The backend creates a matrix from fixed constants today, but
                // this is the boundary where a future/unknown layout would show
                // up as a shape change. Refuse it rather than let the mapper
                // index outside what it was given.
                if matrix.rows != chroma_backend::ring::ROWS
                    || matrix.cols != chroma_backend::ring::COLS
                    || matrix.colors.len() != matrix.rows * matrix.cols
                {
                    let reason = format!(
                        "Chroma matrix shape {}x{} ({} cells) does not match the known {}x{} layout",
                        matrix.rows,
                        matrix.cols,
                        matrix.colors.len(),
                        chroma_backend::ring::ROWS,
                        chroma_backend::ring::COLS
                    );
                    return self.fail_and_hold(model, now, &reason);
                }

                let colors = Self::map_matrix(&matrix, model);
                if colors.len() != model.keys.len() {
                    let reason = format!(
                        "Chroma mapping produced {} colours for {} keys",
                        colors.len(),
                        model.keys.len()
                    );
                    return self.fail_and_hold(model, now, &reason);
                }

                self.last_tick = Some(probe.newest_tick);
                self.last_good_at = Some(now);
                self.last_ms = started.elapsed().as_secs_f32() * 1e3;
                self.last_matrix_was_uniform = matrix.is_uniform();
                self.last_colors = colors.clone();
                self.available = true;
                self.reason = None;
                self.detail = format!(
                    "{}x{}, tick {}, layout {}, {:.2} ms",
                    matrix.rows, matrix.cols, probe.newest_tick, probe.layout, self.last_ms
                );
                Ok(SourceOutput {
                    per_key: colors,
                    bands: None,
                    detail: self.detail.clone(),
                })
            }
            Err(error) => {
                let reason = format!("the Chroma shared-memory read failed: {error}");
                self.fail_and_hold(model, now, &reason)
            }
        }
    }

    fn status(&self) -> SourceStatus {
        let caveat = if self.available {
            Some(
                "Reads the Chroma 4.x shared-memory ring, which holds what applications asked the service to render — not Synapse's own composite. The 6x22 geometry is reverse-engineered.",
            )
        } else {
            None
        };
        SourceStatus {
            name: "Razer Chroma".into(),
            kind: "chroma".into(),
            available: self.available,
            simulated: false,
            reason: self.reason.clone().or_else(|| caveat.map(str::to_string)),
            detail: if self.last_matrix_was_uniform && self.available {
                format!("{} (no application is driving the matrix)", self.detail)
            } else {
                self.detail.clone()
            },
            sample_ms: self.last_ms,
            samples: self.samples,
            errors: self.errors,
        }
    }

    fn is_simulated(&self) -> bool {
        false
    }
}

/// The policy the bridge will hand to a new session.
pub fn policy_for(settings: &Settings) -> SafetyPolicy {
    SafetyPolicy {
        allowed_intents: vec![atk_protocol::WriteIntent::Lighting],
        allow_unverified_writes: settings.general.experimental,
        max_reports_per_second: safety_ceiling(settings),
        min_firmware_major: 1,
    }
}

/// Convenience for tests and the CLI: a bridge over the simulated device with
/// the default settings.
pub fn simulated_bridge() -> Bridge {
    let model = device_models::builtin_models()
        .expect("built-in models parse")
        .into_iter()
        .find(|model| model.transport.is_mock())
        .expect("a simulated model exists");
    let settings = Settings::default();
    let mut bridge = Bridge::new(model.clone(), settings);
    bridge.set_session(Some(AtkSession::simulated(&model)));
    bridge
}

#[cfg(test)]
mod tests {
    use super::*;
    use atk_hid::mock::{MockConfig, MockTransport};
    use atk_hid::session::SessionInfo;
    use atk_hid::transport::DeviceIdentity;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn driven(bridge: &mut Bridge, count: usize) {
        let mut now = Instant::now();
        for _ in 0..count {
            now += Duration::from_millis(20);
            bridge.tick(now);
        }
    }

    /// A bridge whose session is the simulator, but whose gate is a real board's:
    /// everything unverified. This is the shape a genuine FUZZY63 V2 has on the
    /// day it is first plugged in.
    fn unverified_real_bridge() -> Bridge {
        let mut bridge = simulated_bridge();
        bridge.gate = WriteGate::default();
        bridge
    }

    #[test]
    fn an_unverified_board_is_never_written_to() {
        let mut bridge = unverified_real_bridge();
        let before = bridge.status().metrics.leds_written;
        let outcome = bridge.tick(Instant::now() + Duration::from_millis(20));

        assert!(
            matches!(outcome, TickOutcome::OutputDisabled { .. }),
            "expected the gate to refuse, got {outcome:?}"
        );
        assert_eq!(
            bridge.status().metrics.leds_written,
            before,
            "not one LED may be written without evidence"
        );
        assert!(
            bridge.last_report().is_none(),
            "no report reached the transport"
        );
    }

    #[test]
    fn user_authorisation_alone_does_not_open_the_gate() {
        let mut bridge = unverified_real_bridge();
        bridge.gate.user_authorised = true;
        let outcome = bridge.tick(Instant::now() + Duration::from_millis(20));
        assert!(matches!(outcome, TickOutcome::OutputDisabled { .. }));
        assert!(bridge.last_report().is_none());
    }

    #[test]
    fn a_matching_product_id_alone_does_not_open_the_gate() {
        let mut bridge = unverified_real_bridge();
        bridge.gate.user_authorised = true;
        bridge.gate.identity_confirmed = true;
        let outcome = bridge.tick(Instant::now() + Duration::from_millis(20));
        assert!(
            matches!(outcome, TickOutcome::OutputDisabled { .. }),
            "identity without protocol evidence is not enough"
        );
    }

    #[test]
    fn a_closed_batch_path_does_not_fall_back_to_unverified_per_led_writes() {
        // Static writes are verified, so the diff path is legitimate; but the
        // batch path is closed, and that must not be read as permission to send
        // per-key configuration writes at frame rate.
        let mut bridge = simulated_bridge();
        bridge.gate.realtime_verified = false;
        bridge.gate.volatile_write_verified = false;

        let outcome = bridge.tick(Instant::now() + Duration::from_millis(20));
        assert!(
            matches!(outcome, TickOutcome::OutputDisabled { .. }),
            "volatility unknown means no continuous output at all, got {outcome:?}"
        );
    }

    #[test]
    fn a_bootloader_device_is_refused_outright() {
        let mut bridge = simulated_bridge();
        bridge.gate.bootloader = true;
        let outcome = bridge.tick(Instant::now() + Duration::from_millis(20));
        match outcome {
            TickOutcome::OutputDisabled { reason } => {
                assert!(reason.contains("bootloader"), "{reason}")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(bridge.last_report().is_none());
    }

    #[test]
    fn a_simulated_bridge_still_streams_after_the_gate_work() {
        // The hardening above must not have locked out the simulator, which is
        // how the whole pipeline is exercised without hardware.
        let mut bridge = simulated_bridge();
        let outcome = bridge.tick(Instant::now() + Duration::from_millis(20));
        assert!(
            matches!(outcome, TickOutcome::Sent { .. }),
            "got {outcome:?}"
        );
        assert!(bridge.last_report().is_some());
    }

    #[test]
    fn a_frame_never_holds_more_colours_than_the_board_has_leds() {
        // The defect this locks down: the model's `led_count` is the *total*
        // physical count, so multiplying it by the plane count produced 252
        // colours for a 126-LED board - two reports per frame, wrong positions.
        let bridge = simulated_bridge();
        let model = bridge.model();

        assert_eq!(
            model.lighting.led_count, 126,
            "the board has 126 physical LEDs"
        );
        assert_eq!(model.keys.len(), 63, "63 keys, two LEDs each");
        assert_eq!(bridge.layout.planes, 2);
        assert_eq!(bridge.layout.leds_per_plane, 63);
        assert_eq!(
            bridge.layout.color_count(),
            model.lighting.led_count as usize,
            "a frame must hold exactly the physical LED count"
        );
        assert_eq!(bridge.frame.color_count(), 126);
    }

    #[test]
    fn one_changed_frame_produces_the_vendor_two_report_split() {
        let mut bridge = simulated_bridge();
        let before = bridge.status().metrics.reports_sent;
        let before_leds = bridge.status().metrics.leds_written;

        driven(&mut bridge, 5);

        let metrics = &bridge.status().metrics;
        let reports = metrics.reports_sent - before;
        let leds = metrics.leds_written - before_leds;
        assert!(reports > 0, "frames were sent");
        // ATK HUB caps a 0x20 packet at 125 LEDs, so a 126-LED board goes out as
        // 125 + 1: two reports per frame, never one count=126 report.
        assert_eq!(leds % 126, 0, "whole boards written, got {leds} LEDs");
        let frames = leds / 126;
        assert_eq!(
            reports,
            frames * 2,
            "each 126-LED board is the vendor 125+1 split"
        );
    }

    #[test]
    fn a_simulated_board_receives_real_batch_colour_reports() {
        // The point of this test is that the 0x20 report is actually built and
        // handed to the transport. A counter that says "wrote 126 LEDs" proves
        // nothing about what crossed the wire.
        let mut bridge = simulated_bridge();
        assert_eq!(
            bridge.write_gate().strategy(),
            OutputStrategy::FullFrameStream,
            "a simulated board must take the batch path"
        );

        driven(&mut bridge, 12);

        let report = bridge
            .last_report()
            .expect("a report reached the transport");
        assert_eq!(report[0], 0x20, "command byte");
        assert_eq!(report[1], 1, "streaming mode");
        // The vendor caps a packet at 125 LEDs, so the board ships as 125 + 1
        // and the last report is the 1-LED tail, not a count=126 whole board.
        assert_eq!(report[4], 1, "the tail report carries the 126th LED");
        assert_eq!(report.len(), proto::rgb_stream::VENDOR_REPORT_BYTES);

        let metrics = &bridge.status().metrics;
        assert!(metrics.reports_sent >= 2, "125+1 means at least two reports");
        assert!(
            metrics.leds_written >= 126,
            "at least one full board was written, got {}",
            metrics.leds_written
        );
    }

    #[test]
    fn a_real_device_without_verified_evidence_does_not_stream() {
        // Everything the gate needs is false until someone has actually written
        // to a board and confirmed the result.
        let gate = WriteGate::default();
        assert_eq!(gate.strategy(), OutputStrategy::LegacyDiff);
    }

    #[test]
    fn a_simulated_bridge_produces_frames_and_writes_leds() {
        let mut bridge = simulated_bridge();
        driven(&mut bridge, 30);
        let status = bridge.status();
        assert!(status.metrics.frames > 0);
        assert!(
            status.metrics.leds_written > 0,
            "no LED ever reached the device"
        );
        assert!(status.simulated);
    }

    #[test]
    fn the_preview_slot_tracks_the_frame() {
        let mut bridge = simulated_bridge();
        driven(&mut bridge, 5);
        let mut frame = Frame::new(2, 126);
        assert!(bridge.preview().take_if_newer(0, &mut frame).is_some());
        assert!(!frame.is_dark(), "the preview must show the test pattern");
    }

    #[test]
    fn the_budget_bounds_a_frame_and_the_rest_rides_the_next() {
        let mut bridge = simulated_bridge();
        // The write budget is a per-LED concept from the legacy protocol. A board
        // on the batch path writes a whole frame at once and has no use for it,
        // so this test pins the bridge to the diff strategy explicitly instead of
        // relying on the simulated device's default.
        bridge.gate = WriteGate::default();
        bridge.gate.user_authorised = true;
        bridge.gate.identity_confirmed = true;
        bridge.gate.firmware_compatible = true;
        bridge.gate.protocol_discovered = true;
        // Continuous per-LED output additionally requires that a colour write is
        // known to be volatile; without it the engine refuses to loop at all.
        bridge.gate.volatile_write_verified = true;
        bridge.settings.lighting.write_budget = 8;
        assert_eq!(bridge.gate.strategy(), OutputStrategy::LegacyDiff);
        let mut now = Instant::now();
        now += Duration::from_millis(20);
        let outcome = bridge.tick(now);
        match outcome {
            TickOutcome::Sent { leds } => assert!(leds <= 8, "{leds} LEDs in one frame"),
            other => panic!("expected a sent frame, got {other:?}"),
        }
        assert_eq!(bridge.status().scheduler.unwrap().frames_written, 1);
    }

    #[test]
    fn disabling_lighting_stops_the_loop() {
        let mut bridge = simulated_bridge();
        let mut settings = bridge.settings().clone();
        settings.lighting.enabled = false;
        bridge.apply_settings(settings);
        let mut now = Instant::now();
        for _ in 0..5 {
            now += Duration::from_millis(20);
            assert_eq!(bridge.tick(now), TickOutcome::Idle);
        }
    }

    #[test]
    fn no_device_is_reported_rather_than_silently_dropped() {
        let model = device_models::builtin_models().unwrap().remove(1);
        let mut bridge = Bridge::new(model, Settings::default());
        let mut now = Instant::now();
        now += Duration::from_millis(20);
        assert_eq!(bridge.tick(now), TickOutcome::NoDevice);
    }

    #[test]
    fn static_colour_reaches_every_led() {
        let mut bridge = simulated_bridge();
        let mut settings = bridge.settings().clone();
        settings.source.kind = SourceKind::Static;
        settings.source.static_color = 0x00ff00;
        settings.lighting.color = lighting_engine::ColorSettings::default();
        settings.lighting.write_budget = 200;
        bridge.apply_settings(settings);

        // Two frames: the budget allows a full board, so one is enough.
        driven(&mut bridge, 3);
        let mut frame = Frame::new(2, 126);
        bridge.preview().take_if_newer(0, &mut frame);
        for key in bridge.model().keys.iter().take(10) {
            let color = frame.get(0, key.led_upper.unwrap() as usize);
            assert_eq!(color, Rgb8::new(0, 255, 0), "{} is wrong", key.code);
        }
    }

    #[test]
    fn releasing_without_a_captured_block_is_an_honest_error() {
        let mut bridge = simulated_bridge();
        let error = bridge.release().unwrap_err();
        assert!(error.contains("never read"), "{error}");
    }

    #[test]
    fn release_restores_what_was_read() {
        let mut bridge = simulated_bridge();
        bridge.capture_original_light();
        let message = bridge.release().unwrap();
        assert!(message.contains("restored"), "{message}");
        assert!(!bridge.status().running);
    }

    #[test]
    fn source_switch_resets_the_diff() {
        let mut bridge = simulated_bridge();
        driven(&mut bridge, 2);
        let mut settings = bridge.settings().clone();
        settings.source.kind = SourceKind::Static;
        bridge.apply_settings(settings);
        // Everything is dirty again, so a frame must still produce writes.
        let mut now = Instant::now() + Duration::from_millis(100);
        match bridge.tick(now) {
            TickOutcome::Sent { leds } => assert!(leds > 0),
            other => panic!("{other:?}"),
        }
        now += Duration::from_millis(100);
        let _ = now;
    }

    #[test]
    fn priority_score_is_squared_change_times_class_weight() {
        let weights = LightingWeights::default();
        let previous = vec![[0u8, 0, 0]; 4];
        let pixels = vec![
            [10, 0, 0], // main: 100 × 1.0 = 100
            [12, 0, 0], // ambient: 144 × 0.5 = 72
            [20, 0, 0], // ambient: 400 × 0.5 = 200, biggest score
            [10, 0, 0], // main: 100 × 1.0 = 100, ties with index 0
        ];
        let class_of = |index: usize| match index {
            0 | 3 => LedClass::MainKey,
            _ => LedClass::Ambient,
        };
        let ranked = rank_dirty(&[0, 1, 2, 3], &pixels, &previous, &weights, class_of);
        // A smaller main-key change (index 0) still beats a larger ambient
        // change (index 1); equal scores keep the lower frame index first.
        assert_eq!(ranked, vec![2, 0, 3, 1]);
    }

    #[test]
    fn changing_a_class_weight_changes_the_order() {
        let previous = vec![[0u8, 0, 0]; 2];
        let pixels = vec![[10, 0, 0], [10, 0, 0]];
        let class_of = |index: usize| match index {
            0 => LedClass::MainKey,
            _ => LedClass::Ambient,
        };
        let main_first = LightingWeights {
            main_key: 1.0,
            ambient: 0.5,
        };
        let ambient_first = LightingWeights {
            main_key: 0.5,
            ambient: 1.0,
        };
        assert_eq!(
            rank_dirty(&[0, 1], &pixels, &previous, &main_first, &class_of),
            vec![0, 1]
        );
        assert_eq!(
            rank_dirty(&[0, 1], &pixels, &previous, &ambient_first, &class_of),
            vec![1, 0]
        );
    }

    #[test]
    fn default_classification_uses_upper_and_lower_led_positions() {
        let bridge = simulated_bridge();
        let model = bridge.model();
        let leds_per_plane = model.lighting.led_count as usize;
        let key = model
            .keys
            .iter()
            .find(|key| key.led_upper.is_some() && key.led_lower.is_some())
            .expect("the built-in model has dual-position keys");
        let upper = key.led_upper.unwrap() as usize;
        let lower = key.led_lower.unwrap() as usize;

        assert_eq!(
            classify_frame_led(model, leds_per_plane, upper),
            LedClass::MainKey,
            "the upper LED is a main-key LED"
        );
        assert_eq!(
            classify_frame_led(model, leds_per_plane, lower),
            LedClass::Ambient,
            "the lower LED is an ambient/accent LED"
        );
        assert_eq!(
            classify_frame_led(model, leds_per_plane, leds_per_plane + lower),
            LedClass::Ambient,
            "every LED on plane 1 is an ambient/accent LED"
        );
        assert_eq!(
            classify_frame_led(model, leds_per_plane, 0),
            LedClass::MainKey,
            "plane 0 starts with the first key's upper LED"
        );
    }

    #[test]
    fn chroma_source_reports_why_it_cannot_run() {
        let source = ChromaSource::new();
        let status = source.status();
        if !status.available {
            assert!(status.reason.is_some(), "unavailable without a reason");
        }
    }

    type ChromaRead = Result<
        (
            chroma_backend::RazerMatrix,
            chroma_backend::shm::Probe,
            chroma_backend::ring::ColourEncoding,
        ),
        chroma_backend::shm::ShmError,
    >;

    fn chroma_probe(tick: u64) -> chroma_backend::shm::Probe {
        chroma_backend::shm::Probe {
            section_name: "synthetic".into(),
            section_size: chroma_backend::shm::LAYOUT_BYTES,
            live_records: 1,
            newest_tick: tick,
            layout: chroma_backend::shm::LAYOUT_ID.into(),
            head: 1,
            fingerprint: chroma_backend::shm::LayoutFingerprint {
                layout: chroma_backend::shm::LAYOUT_ID.into(),
                section_bytes: chroma_backend::shm::LAYOUT_BYTES,
                expected_bytes: chroma_backend::shm::LAYOUT_BYTES,
                head: 1,
                header_reserved: 0,
                stride: chroma_backend::ring::STRIDE,
                depth: chroma_backend::ring::DEPTH,
                record_offset: chroma_backend::ring::RECORD0,
                grid_rows: chroma_backend::ring::ROWS,
                grid_cols: chroma_backend::ring::COLS,
                grid_offset: chroma_backend::ring::GRID,
                tick_offset: chroma_backend::ring::TICK,
            },
        }
    }

    fn chroma_ok(color: u32, tick: u64) -> ChromaRead {
        let mut matrix = chroma_backend::RazerMatrix::new(
            chroma_backend::ring::ROWS,
            chroma_backend::ring::COLS,
        );
        for word in matrix.colors.iter_mut() {
            *word = color;
        }
        Ok((
            matrix,
            chroma_probe(tick),
            chroma_backend::ring::ColourEncoding::Decoded,
        ))
    }

    fn scripted_chroma(results: Vec<ChromaRead>) -> ChromaSource {
        let queue = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
            results,
        )));
        ChromaSource::with_reader(Box::new(move || {
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(chroma_backend::shm::ShmError::Empty))
        }))
    }

    fn chroma_model() -> DeviceModel {
        DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).unwrap()
    }

    fn chroma_mapping() -> lighting_engine::SpatialMapping {
        lighting_engine::SpatialMapping::Uniform {
            region: lighting_engine::SampleRegion::FULL,
        }
    }

    #[test]
    fn a_structural_mismatch_is_reported_unavailable_and_never_becomes_a_colour() {
        let mut source = scripted_chroma(vec![Err(
            chroma_backend::shm::ShmError::UnsupportedLayout {
                size: chroma_backend::shm::LAYOUT_BYTES + 8,
                expected: chroma_backend::shm::LAYOUT_BYTES,
                layout: chroma_backend::shm::LAYOUT_ID,
            },
        )]);
        let error = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                Instant::now(),
            )
            .unwrap_err();
        let SourceError::Unavailable(reason) = &error else {
            panic!("expected Unavailable, got {error:?}");
        };
        assert!(reason.contains("different Synapse"), "{reason}");
        let status = source.status();
        assert!(!status.available, "a bad layout must not look available");
        assert!(!status.simulated, "Chroma must never claim to be simulated");
        let reported = status.reason.unwrap_or_default();
        assert!(reported.contains("different Synapse"), "{reported}");
    }

    #[test]
    fn a_rejected_read_holds_the_last_valid_frame_only_for_the_grace_window() {
        let red = 0x0000_00ff; // Razer-packed red
        let now = Instant::now();
        let mut source = scripted_chroma(vec![
            chroma_ok(red, 100),
            Err(chroma_backend::shm::ShmError::HeaderTickMismatch {
                head: 1,
                slot: 0,
                tick: 100,
                other_slot: 1,
                other_tick: 200,
            }),
            Err(chroma_backend::shm::ShmError::HeaderTickMismatch {
                head: 1,
                slot: 0,
                tick: 100,
                other_slot: 1,
                other_tick: 200,
            }),
        ]);

        let first = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                now,
            )
            .unwrap();
        assert_eq!(first.per_key[0], Rgb8::new(255, 0, 0));

        // Inside the grace window the old frame is returned, but the source
        // already reports why it is not healthy.
        let held = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                now + Duration::from_millis(100),
            )
            .unwrap();
        assert_eq!(
            held.per_key, first.per_key,
            "the held frame must be the last valid one"
        );
        assert!(
            held.detail.contains("holding the last valid"),
            "{}",
            held.detail
        );
        let status = source.status();
        assert!(!status.available);
        assert!(
            status.reason.unwrap_or_default().contains("inconsistent"),
            "the structural reason must reach the status"
        );

        // Past the window the source fails; the engine then stops writing and
        // the board keeps its last frame.
        let error = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                now + Duration::from_secs(2),
            )
            .unwrap_err();
        assert!(matches!(error, SourceError::Unavailable(_)), "{error:?}");
    }

    #[test]
    fn a_backwards_tick_is_refused_once_and_a_restarted_service_recovers() {
        let red = 0x0000_00ff;
        let blue = 0x00ff_0000;
        let now = Instant::now();
        let mut source = scripted_chroma(vec![
            chroma_ok(red, 200),
            chroma_ok(blue, 100), // Synapse restarted: tick rewound
            chroma_ok(blue, 100), // stable again
        ]);

        let first = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                now,
            )
            .unwrap();
        assert_eq!(first.per_key[0], Rgb8::new(255, 0, 0));

        let refused = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                now + Duration::from_millis(100),
            )
            .unwrap();
        assert_eq!(
            refused.per_key, first.per_key,
            "a backwards tick must not repaint the board, even inside the hold window"
        );
        let status = source.status();
        assert!(!status.available);
        assert!(
            status.reason.unwrap_or_default().contains("backwards"),
            "the reason must name the backwards tick"
        );

        let recovered = source
            .sample(
                &chroma_model(),
                &chroma_mapping(),
                DualLedMode::SameColor,
                now + Duration::from_millis(200),
            )
            .unwrap();
        assert_eq!(recovered.per_key[0], Rgb8::new(0, 0, 255));
        let status = source.status();
        assert!(status.available, "a stable tick must restore availability");
        assert!(status.detail.contains("tick 100"), "{}", status.detail);
    }

    #[test]
    fn chroma_source_never_substitutes_itself_with_a_simulated_source() {
        let mut settings = Settings::default();
        settings.source.kind = SourceKind::Chroma;
        let source = make_source(&settings);
        let status = source.status();
        assert_eq!(status.kind, "chroma");
        assert!(
            !status.simulated,
            "Chroma is a real read route, never a simulator"
        );
    }

    /// A bridge over a simulator whose connection can be pulled on demand,
    /// standing in for another application holding the keyboard's HID handle.
    fn bridge_with_disconnectable_mock() -> (Bridge, atk_hid::mock::MockHandle) {
        let model = device_models::builtin_models()
            .expect("built-in models parse")
            .into_iter()
            .find(|model| model.transport.is_mock())
            .expect("a simulated model exists");
        let settings = Settings::default();
        let mut bridge = Bridge::new(model.clone(), settings.clone());
        let mock = atk_hid::mock::MockTransport::new(atk_hid::mock::MockConfig {
            led_count: model.lighting.led_count as usize,
            // A starved link makes write reports time out. That is a recoverable
            // failure (another application may hold the keyboard), not a lost
            // handle, so it must pause writes instead of dropping the session.
            reports_per_second: 1,
            ..Default::default()
        });
        let handle = mock.handle();
        let info = SessionInfo {
            product: Some(model.display_name.clone()),
            manufacturer: Some("ATK ChromaBridge simulator".into()),
            transport: "simulated (disconnectable)".into(),
            simulated: true,
            ..Default::default()
        };
        let session = AtkSession::new(Box::new(mock), policy_for(&settings), info);
        bridge.set_session(Some(session));
        (bridge, handle)
    }

    #[test]
    fn repeated_write_failures_pause_writes_and_report_why() {
        let (mut bridge, _handle) = bridge_with_disconnectable_mock();
        // The other application has the keyboard: every colour write times out.
        let mut now = Instant::now();
        for _ in 0..3 {
            now += Duration::from_millis(100);
            let _ = bridge.tick(now);
        }

        let status = bridge.status();
        assert!(
            status.writes_paused,
            "three failed colour writes must pause the bridge"
        );
        assert!(status.write_pause_remaining_secs > 0);
        assert!(
            status.metrics.write_errors >= 3,
            "the failures must be counted, got {}",
            status.metrics.write_errors
        );
        let last_error = status.last_error.unwrap_or_default();
        assert!(
            last_error.contains("another application"),
            "the status must name the likely cause, got {last_error:?}"
        );

        // While paused, no write is attempted, so the error count stops
        // growing and every tick reports the same reason.
        let errors_after_pause = status.metrics.write_errors;
        for _ in 0..10 {
            now += Duration::from_millis(100);
            match bridge.tick(now) {
                TickOutcome::Deferred { reason } => assert_eq!(reason, WRITE_PAUSE_REASON),
                other => panic!("expected a paused tick, got {other:?}"),
            }
        }
        assert_eq!(
            bridge.status().metrics.write_errors,
            errors_after_pause,
            "paused ticks must not keep hammering the HID handle"
        );
        assert!(bridge.status().writes_paused);

        // A fresh session — a handle the other application is not holding —
        // clears the pause so the next frame is allowed to try again.
        bridge.set_session(Some(AtkSession::new(
            Box::new(atk_hid::mock::MockTransport::new(
                atk_hid::mock::MockConfig::default(),
            )),
            SafetyPolicy::default(),
            SessionInfo {
                simulated: true,
                transport: "simulated (fresh handle)".into(),
                ..Default::default()
            },
        )));
        assert!(!bridge.status().writes_paused);
        assert_eq!(bridge.status().write_pause_remaining_secs, 0);
    }

    // -----------------------------------------------------------------------
    // power resume and USB hotplug state machine
    // -----------------------------------------------------------------------

    /// A simulated session over a transport whose connected flag the test can
    /// pull, so a write fails exactly the way an unplugged HID handle does.
    fn controllable_session(model: &DeviceModel) -> (AtkSession, atk_hid::mock::MockHandle) {
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        let handle = mock.handle();
        let info = AtkSession::simulated(model).info().clone();
        (
            AtkSession::new(Box::new(mock), SafetyPolicy::default(), info),
            handle,
        )
    }

    #[derive(Clone, Copy)]
    enum FakeSession {
        Simulated,
        /// A non-simulated session whose identity is present but whose gate is
        /// deliberately unverified (no descriptor/volatility evidence).
        RealUnverified,
    }

    struct FakeProvider {
        model: DeviceModel,
        kind: FakeSession,
        calls: Arc<AtomicUsize>,
        fail_remaining: Arc<AtomicUsize>,
    }

    impl FakeProvider {
        fn new(
            model: &DeviceModel,
            kind: FakeSession,
            fail_remaining: usize,
        ) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    model: model.clone(),
                    kind,
                    calls: calls.clone(),
                    fail_remaining: Arc::new(AtomicUsize::new(fail_remaining)),
                },
                calls,
            )
        }
    }

    impl SessionProvider for FakeProvider {
        fn reopen(&mut self) -> Result<AtkSession, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self
                .fail_remaining
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err("no HID collection matches".into());
            }
            match self.kind {
                FakeSession::Simulated => Ok(AtkSession::simulated(&self.model)),
                FakeSession::RealUnverified => {
                    let mut mock = MockTransport::new(MockConfig {
                        latency: Duration::from_micros(10),
                        jitter: Duration::ZERO,
                        output_report_len: 385,
                        ..Default::default()
                    });
                    mock.set_identity(DeviceIdentity {
                        vendor_id: 0x373b,
                        product_id: 0x12a6,
                        usage_page: 0xff60,
                        usage: 0x61,
                        output_report_len: 385,
                    });
                    let info = SessionInfo {
                        vendor_id: 0x373b,
                        product_id: 0x12a6,
                        usage_page: 0xff60,
                        usage: 0x61,
                        firmware: Some("2.10".into()),
                        simulated: false,
                        ..Default::default()
                    };
                    Ok(AtkSession::new(
                        Box::new(mock),
                        SafetyPolicy::default(),
                        info,
                    ))
                }
            }
        }
    }

    fn static_green_settings() -> Settings {
        let mut settings = Settings::default();
        settings.source.kind = SourceKind::Static;
        settings.source.static_color = 0x00ff00;
        settings.lighting.color = lighting_engine::ColorSettings::default();
        settings
    }

    #[test]
    fn unplugging_on_write_marks_disconnected_and_recovers_with_backoff() {
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let (session, handle) = controllable_session(&model);
        bridge.set_session(Some(session));
        let (provider, calls) = FakeProvider::new(&model, FakeSession::Simulated, 1);
        bridge.install_session_provider(Box::new(provider));

        let t0 = Instant::now();
        let mut now = t0 + Duration::from_millis(100);
        assert!(matches!(bridge.tick(now), TickOutcome::Sent { .. }));
        let written_before = bridge.status().metrics.leds_written;

        // Pull the cable: the next batch write reports "device disconnected".
        handle.set_connected(false);
        now = t0 + Duration::from_millis(200);
        let outcome = bridge.tick(now);
        assert_eq!(
            outcome,
            TickOutcome::NoDevice,
            "lost handle must not look sent"
        );
        let status = bridge.status();
        assert!(!status.connected, "status must not claim a dead handle");
        assert!(status
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("device lost"));
        assert!(matches!(
            status.connection_state,
            ConnectionState::Reconnecting { .. }
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "first retry waits for backoff");
        assert_eq!(status.metrics.leds_written, written_before, "no fake writes");

        // Before the initial 500 ms delay expires: still no discovery.
        now = t0 + Duration::from_millis(600);
        assert_eq!(bridge.tick(now), TickOutcome::NoDevice);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!bridge.is_connected());

        // First retry is allowed; the provider fails once and backs off again.
        now = t0 + Duration::from_millis(750);
        assert_eq!(bridge.tick(now), TickOutcome::NoDevice);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let status = bridge.status();
        assert!(!status.connected);
        assert!(status
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("will retry"));
        assert_eq!(status.metrics.leds_written, written_before);
        assert!(matches!(
            status.connection_state,
            ConnectionState::Reconnecting { .. }
        ));

        // Second retry (now after the doubled delay) returns a fresh session.
        now = t0 + Duration::from_millis(1_800);
        let _ = bridge.tick(now);
        assert!(bridge.is_connected(), "fresh session must be attached");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let status = bridge.status();
        assert_eq!(status.connection_state, ConnectionState::Connected);
        assert_eq!(status.recoveries, 1);
        assert!(status.last_error.is_none());
        assert_eq!(status.reconnect_attempts, 0, "backoff resets after success");

        // Output continues from the current source on the recovered handle.
        now += Duration::from_millis(100);
        assert!(matches!(bridge.tick(now), TickOutcome::Sent { .. }));
        assert!(bridge.status().metrics.leds_written > written_before);
    }

    #[test]
    fn resume_with_a_dead_handle_rediscovers_and_keeps_the_current_source() {
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), static_green_settings());
        let (session, handle) = controllable_session(&model);
        bridge.set_session(Some(session));
        let (provider, calls) = FakeProvider::new(&model, FakeSession::Simulated, 0);
        bridge.install_session_provider(Box::new(provider));

        let t0 = Instant::now();
        let mut now = t0 + Duration::from_millis(100);
        assert!(matches!(bridge.tick(now), TickOutcome::Sent { .. }));
        let written_before = bridge.status().metrics.leds_written;

        // The handle died while the machine slept; the source is unchanged.
        handle.set_connected(false);
        now += Duration::from_millis(100);
        bridge.on_system_resume(now);
        let outcome = bridge.tick(now);
        assert!(
            matches!(outcome, TickOutcome::Sent { .. }),
            "got {outcome:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1, "resume triggers one reopen");
        let status = bridge.status();
        assert!(status.connected);
        assert_eq!(status.recoveries, 1);
        assert!(status.metrics.leds_written > written_before);

        // The preview still shows the static green source after recovery.
        let mut frame = Frame::new(2, 126);
        assert!(bridge.preview().take_if_newer(0, &mut frame).is_some());
        let key = bridge
            .model()
            .keys
            .iter()
            .find(|key| key.led_upper.is_some())
            .expect("a key with a main LED");
        assert_eq!(
            frame.get(0, key.led_upper.unwrap() as usize),
            Rgb8::new(0, 255, 0),
            "colour source must continue unchanged after resume"
        );
    }

    #[test]
    fn resume_with_a_live_handle_does_not_reopen() {
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let (session, _handle) = controllable_session(&model);
        bridge.set_session(Some(session));
        let (provider, calls) = FakeProvider::new(&model, FakeSession::Simulated, 0);
        bridge.install_session_provider(Box::new(provider));

        let now = Instant::now() + Duration::from_millis(100);
        assert!(matches!(bridge.tick(now), TickOutcome::Sent { .. }));
        bridge.on_system_resume(now + Duration::from_millis(50));
        let _ = bridge.tick(now + Duration::from_millis(200));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "a live handle is reused");
        assert!(bridge.is_connected());
        assert_eq!(bridge.status().recoveries, 0);
    }

    #[test]
    fn failed_resume_recovery_reports_unavailable_and_never_fakes_writes() {
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let (session, handle) = controllable_session(&model);
        bridge.set_session(Some(session));
        let (provider, calls) = FakeProvider::new(&model, FakeSession::Simulated, usize::MAX);
        bridge.install_session_provider(Box::new(provider));

        let t0 = Instant::now();
        let mut now = t0 + Duration::from_millis(100);
        assert!(matches!(bridge.tick(now), TickOutcome::Sent { .. }));
        let before = bridge.status().metrics.clone();

        handle.set_connected(false);
        now += Duration::from_millis(100);
        bridge.on_system_resume(now);
        let outcome = bridge.tick(now);
        assert_eq!(outcome, TickOutcome::NoDevice);

        let status = bridge.status();
        assert!(!status.connected);
        assert!(matches!(
            status.connection_state,
            ConnectionState::Reconnecting { .. }
        ));
        assert!(
            status
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("device unavailable; will retry"),
            "{:?}",
            status.last_error
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "recovery attempted immediately"
        );
        assert_eq!(status.metrics.leds_written, before.leds_written);
        assert_eq!(status.metrics.reports_sent, before.reports_sent);
        assert!(
            !bridge.write_gate().allows_static_write(),
            "a dropped session must close the gate"
        );

        // Further ticks before the backoff expires neither write nor discover.
        now += Duration::from_millis(100);
        assert_eq!(bridge.tick(now), TickOutcome::NoDevice);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(bridge.status().metrics.leds_written, before.leds_written);
    }

    #[test]
    fn write_errors_that_are_not_device_loss_keep_the_session() {
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            // One report per second: the 125+1 split makes the second report
            // time out without the handle being gone.
            reports_per_second: 1,
            ..Default::default()
        });
        let info = AtkSession::simulated(&model).info().clone();
        bridge.set_session(Some(AtkSession::new(
            Box::new(mock),
            SafetyPolicy::default(),
            info,
        )));

        let now = Instant::now() + Duration::from_millis(20);
        let outcome = bridge.tick(now);
        assert!(
            matches!(outcome, TickOutcome::Sent { .. }),
            "got {outcome:?}"
        );
        let status = bridge.status();
        assert!(status.connected, "a timeout is not a lost handle");
        assert_eq!(status.connection_state, ConnectionState::Connected);
        assert!(status.metrics.write_errors >= 1);
        assert!(status.last_error.is_some());
    }

    #[test]
    fn reconnect_does_not_open_the_gate_for_an_unverified_board() {
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let (session, handle) = controllable_session(&model);
        bridge.set_session(Some(session));
        let (provider, _calls) = FakeProvider::new(&model, FakeSession::RealUnverified, 0);
        bridge.install_session_provider(Box::new(provider));

        let t0 = Instant::now();
        let mut now = t0 + Duration::from_millis(100);
        assert!(matches!(bridge.tick(now), TickOutcome::Sent { .. }));

        handle.set_connected(false);
        now += Duration::from_millis(100);
        assert_eq!(bridge.tick(now), TickOutcome::NoDevice);

        // Reconnect returns a real-handle session with no descriptor or
        // volatility evidence: the gate must stay closed.
        now = t0 + Duration::from_millis(800);
        let _ = bridge.tick(now);
        assert!(bridge.is_connected());
        assert!(
            !bridge.write_gate().allows_continuous_diff(),
            "reconnect must not relax WriteGate"
        );
        let outcome = bridge.tick(now + Duration::from_millis(100));
        assert!(
            matches!(outcome, TickOutcome::OutputDisabled { .. }),
            "got {outcome:?}"
        );
        assert!(
            bridge.last_report().is_none(),
            "nothing may reach the transport"
        );
    }

    #[test]
    fn wrong_device_is_refused_by_verify_device_and_keeps_gate_locked() {
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).expect("model");
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            output_report_len: 385,
            ..Default::default()
        });
        mock.set_identity(DeviceIdentity {
            vendor_id: 0x1234,
            product_id: 0x5678,
            usage_page: 0xff60,
            usage: 0x61,
            output_report_len: 385,
        });
        let info = SessionInfo {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x61,
            firmware: Some("2.10".into()),
            simulated: false,
            ..Default::default()
        };
        bridge.set_session(Some(AtkSession::new(
            Box::new(mock),
            SafetyPolicy::default(),
            info,
        )));

        let err = bridge
            .verify_device()
            .expect_err("wrong VID/PID must fail read-only verification");
        assert!(err.contains("identity changed"), "got {err}");
        assert!(!bridge.status().controller_verified);
        assert!(!bridge.status().write_permitted);
    }

    #[test]
    fn bounded_test_requires_verification_stops_on_timeout_and_never_resumes_on_reconnect() {
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).expect("model");
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            output_report_len: 385,
            ..Default::default()
        });
        mock.set_identity(DeviceIdentity {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x61,
            output_report_len: 385,
        });
        let handle = mock.handle();
        let info = SessionInfo {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x61,
            firmware: Some("2.10".into()),
            simulated: false,
            ..Default::default()
        };
        bridge.set_session(Some(AtkSession::new(
            Box::new(mock),
            SafetyPolicy::default(),
            info,
        )));

        let t0 = Instant::now();
        assert!(
            bridge
                .start_bounded_test(BoundedTestMode::Esc, 500, t0)
                .is_err(),
            "unverified session must not start bounded test"
        );

        bridge.verify_device().expect("matching VID/PID passes verify");
        bridge.set_caps_lock_override_for_test(Some(true));
        bridge
            .start_bounded_test(BoundedTestMode::Esc, 500, t0)
            .expect("verified session starts bounded test");

        let outcome = bridge.tick(t0 + Duration::from_millis(10));
        assert!(matches!(outcome, TickOutcome::Sent { leds: 126 }), "got {outcome:?}");
        assert_eq!(bridge.status().metrics.reports_sent, 2);

        let before_timeout_reports = bridge.status().metrics.reports_sent;
        // After deadline expires, bounded test stops and emits zero further reports.
        assert_eq!(bridge.tick(t0 + Duration::from_millis(600)), TickOutcome::Idle);
        assert!(!bridge.status().bounded_test.active);
        assert_eq!(bridge.status().metrics.reports_sent, before_timeout_reports);

        // Restart test, then disconnect: test must stop and never auto-resume on reconnect.
        bridge
            .start_bounded_test(BoundedTestMode::Contrast, 2_000, t0 + Duration::from_millis(700))
            .expect("restart bounded test");
        handle.set_connected(false);
        assert_eq!(
            bridge.tick(t0 + Duration::from_millis(710)),
            TickOutcome::NoDevice
        );
        assert!(!bridge.status().bounded_test.active);
        assert!(!bridge.status().controller_verified);
    }

    #[test]
    fn trusted_device_auto_verifies_on_reconnect_while_wrong_vid_pid_is_refused() {
        let model = DeviceModel::from_json(device_models::BUILTIN_FUZZY63_V2).expect("model");
        let mut bridge = Bridge::new(model.clone(), Settings::default());
        let (provider, _calls) = FakeProvider::new(&model, FakeSession::RealUnverified, 0);
        bridge.install_session_provider(Box::new(provider));

        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            output_report_len: 385,
            ..Default::default()
        });
        mock.set_identity(DeviceIdentity {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x61,
            output_report_len: 385,
        });
        let handle = mock.handle();
        let info = SessionInfo {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            usage_page: 0xff60,
            usage: 0x61,
            firmware: Some("2.10".into()),
            simulated: false,
            ..Default::default()
        };
        bridge.set_session(Some(AtkSession::new(
            Box::new(mock),
            SafetyPolicy::default(),
            info,
        )));
        bridge.verify_device().expect("initial user verification");

        let t0 = Instant::now();
        handle.set_connected(false);
        assert_eq!(bridge.tick(t0 + Duration::from_millis(100)), TickOutcome::NoDevice);

        // Reconnect attaches the trusted VID/PID and auto-runs read-only verification.
        let _ = bridge.tick(t0 + Duration::from_millis(800));
        assert!(bridge.is_connected());
        assert!(bridge.status().controller_verified);
        assert!(bridge.status().write_permitted);
    }

    #[test]
    fn unavailable_lamparray_source_defers_without_sending_black_frame() {
        let mut settings = Settings::default();
        settings.source.kind = SourceKind::LampArray;
        let model = simulated_bridge().model().clone();
        let mut bridge = Bridge::new(model.clone(), settings);
        bridge.set_session(Some(AtkSession::simulated(&model)));
        bridge.source = Box::new(crate::sources::LampArrayFrames::new(Box::new(
            crate::driver_ipc::UnavailableDriverClient::new(),
        )));

        let outcome = bridge.tick(Instant::now() + Duration::from_millis(30));
        assert!(matches!(outcome, TickOutcome::Deferred { .. }), "got {outcome:?}");
        assert_eq!(bridge.status().metrics.reports_sent, 0);
        assert!(bridge.last_report().is_none());
    }
}





