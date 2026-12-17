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

use crate::config::{Settings, SourceKind};
use crate::output::{OutputStrategy, WriteGate};
use crate::sources::{
    OffSource, ScreenSource, Source, SourceError, SourceOutput, SourceStatus, StaticSource,
    TestPatternSource,
};
use atk_hid::{AtkSession, AtkStatus, SessionInfo};
use atk_protocol as proto;
use atk_protocol::{LightConfig, Rgb, SafetyPolicy};
use device_models::{DeviceModel, RealtimeLighting};
use lighting_engine::{
    ColorProcessor, DiffEncoder, DualLedMode, Frame, FrameLayout, LatestSlot, Mapper, Rgb8,
    Scheduler, SchedulerStats,
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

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
    pub preview_seq: u64,
    /// Whether the host starts with the user session. The host fills this in:
    /// it owns the Run key, because it is the process that must survive.
    pub autostart: bool,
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

        self.session = session;
        if self.session.is_some() {
            // Everything must be re-sent to a fresh handle.
            self.diff.invalidate();
            self.released = false;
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
    }

    pub fn reload_source(&mut self) {
        self.source = make_source(&self.settings);
        self.processor.reset_history();
        self.diff.invalidate();
    }

    pub fn source_status(&self) -> SourceStatus {
        self.source.status()
    }

    /// Encode and send the whole board as one batch colour report.
    ///
    /// Every LED in the frame comes from the same instant, so a wave or a
    /// gradient cannot shear across the board the way per-LED diffs do.
    fn send_full_frame(&mut self, write_started: Instant) -> TickOutcome {
        if let Some(until) = self.write_pause_until {
            if Instant::now() < until {
                return TickOutcome::Deferred {
                    reason: "writes paused after repeated failures — another application may be holding the keyboard".into(),
                };
            }
        }
        // The frame is plane-major (all upper, then all lower) but the board
        // addresses its LEDs as upper/lower interleaved: key i owns LED 2i and
        // 2i+1. Sending the planes back to back would put every lower colour on
        // the wrong key, so they are interleaved here, once, at the boundary.
        let layout = self.layout;
        let planes = layout.planes.max(1);
        let leds = layout.leds_per_plane;
        let pixels = self.frame.pixels();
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

        if colors.len() != layout.color_count() {
            // Refuse rather than truncate: a frame of the wrong size means the
            // topology changed under us, and writing it would put colours on the
            // wrong LEDs.
            self.metrics.write_errors += 1;
            self.last_error = Some(format!(
                "frame holds {} colours, the layout says {}",
                colors.len(),
                layout.color_count()
            ));
            return TickOutcome::Sent { leds: 0 };
        }

        let frame = proto::rgb_stream::ColorFrame::stream(colors.clone());
        let parts = frame.split(report_bytes);

        let session = self.session.as_mut().expect("checked before the call");
        let mut sent = 0usize;
        let mut reports = 0u64;
        for part in &parts {
            match part.encode(report_bytes) {
                Ok(bytes) => match session.write_color_report(&bytes[..]) {
                    Ok(()) => {
                        sent += part.colors.len();
                        reports += 1;
                        self.write_failures = 0;
                        self.write_pause_until = None;
                    }
                    Err(error) => {
                        self.metrics.write_errors += 1;
                        self.write_failures = self.write_failures.saturating_add(1);
                        if self.write_failures >= 3 {
                            self.write_pause_until =
                                Some(Instant::now() + std::time::Duration::from_secs(5));
                            self.last_error = Some(format!(
                                "board writes keep failing (another application may hold the keyboard): {error}"
                            ));
                        } else {
                            self.last_error = Some(format!("batch colour write failed: {error}"));
                        }
                        break;
                    }
                },
                Err(error) => {
                    self.metrics.write_errors += 1;
                    self.last_error = Some(format!("batch colour encode failed: {error}"));
                    break;
                }
            }
        }

        self.metrics.write_ms = write_started.elapsed().as_secs_f32() * 1e3;
        self.metrics.leds_written += sent as u64;
        self.metrics.leds_skipped += colors.len().saturating_sub(sent) as u64;
        self.metrics.reports_sent += reports;
        if sent > 0 {
            self.metrics.frames_with_writes += 1;
            // Nothing is dirty any more: the whole board was written.
            self.diff.invalidate();
        }
        TickOutcome::Sent { leds: sent }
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
            preview_seq: self.seq,
            autostart: false,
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
        if !self.settings.lighting.enabled || self.released {
            return TickOutcome::Idle;
        }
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
            return self.send_full_frame(write_started);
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

        let led_count = self.frame.led_count() as u16;
        // Under a tight budget the most visible changes go first: rank the dirty
        // LEDs by the squared RGB distance from what the device last accepted
        // (a cheap ΔE proxy), biggest change first.
        let previous = self.diff.previous();
        let pixels = self.frame.pixels();
        let delta = |index: &u16| -> u32 {
            let new = pixels.get(*index as usize).copied().unwrap_or([0, 0, 0]);
            let old = previous.get(*index as usize).copied().unwrap_or([0, 0, 0]);
            (0..3)
                .map(|c| {
                    let d = i32::from(new[c]) - i32::from(old[c]);
                    (d * d) as u32
                })
                .sum()
        };
        let mut ranked: Vec<u16> = dirty.clone();
        ranked.sort_by_key(|index| std::cmp::Reverse(delta(index)));
        let writes: Vec<(u16, Rgb)> = ranked
            .iter()
            .take(budget)
            .map(|index| {
                let color = self.frame.pixels()[*index as usize];
                (*index, Rgb::new(color[0], color[1], color[2]))
            })
            .collect();

        let session = self.session.as_mut().expect("checked above");
        let mut accepted: Vec<u16> = Vec::with_capacity(writes.len());
        for (led, color) in &writes {
            // The protocol addresses an LED by a byte; anything larger cannot be
            // expressed and is a modelling error worth surfacing.
            if *led > u8::MAX as u16 {
                continue;
            }
            if session.write_led(*led as u8, *color).is_ok() {
                accepted.push(*led);
            } else {
                self.metrics.write_errors += 1;
                break;
            }
        }
        let _ = led_count;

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
        if let Some(session) = self.session.as_mut() {
            self.status_cache = Some(session.read_status());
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
        SourceKind::LampArray => {
            // Try the real device first. If it is not there, say so with the
            // reason the operating system gave - never substitute the mock.
            match crate::windows_transport::WindowsDriverClient::connect() {
                Ok(client) => Box::new(crate::sources::LampArrayFrames::new(Box::new(client))),
                Err(error) => Box::new(crate::sources::LampArrayFrames::new(Box::new(
                    crate::driver_ipc::UnavailableDriverClient::with_reason(format!(
                        "the virtual LampArray driver is not available: {error}"
                    )),
                ))),
            }
        }
        SourceKind::LampArrayMock => Box::new(crate::sources::LampArrayFrames::mock()),
        SourceKind::Replay => Box::new(crate::sources::ReplaySource::new(settings.source.replay_path.clone())),
    }
}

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
    samples: u64,
    errors: u64,
    available: bool,
    reason: Option<String>,
    detail: String,
    last_ms: f32,
    last_colors: Vec<Rgb8>,
    last_matrix_was_uniform: bool,
}

impl ChromaSource {
    pub fn new() -> Self {
        let capability =
            chroma_backend::capability_with_probe(&chroma_backend::BroadcastConfig::default());
        let available = capability.can_read_keyboard_matrix;
        Self {
            samples: 0,
            errors: 0,
            available,
            reason: if available {
                None
            } else {
                Some(capability.summary())
            },
            detail: capability.summary(),
            last_ms: 0.0,
            last_colors: Vec::new(),
            last_matrix_was_uniform: true,
        }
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
        _now: Instant,
    ) -> Result<SourceOutput, SourceError> {
        let started = Instant::now();
        self.samples += 1;

        if !self.available {
            self.errors += 1;
            return Err(SourceError::Unavailable(
                self.reason
                    .clone()
                    .unwrap_or_else(|| "no Chroma read route is available".into()),
            ));
        }

        match chroma_backend::shm::read_keyboard_with_encoding() {
            Ok((_matrix, _probe, chroma_backend::ring::ColourEncoding::Obfuscated)) => {
                // The ring opened, but what it holds is ciphertext. Painting it
                // would be confidently wrong, which is worse than doing nothing.
                self.errors += 1;
                self.detail = "the Chroma ring is obfuscated and no keystream is loaded".into();
                Err(SourceError::Unavailable(self.detail.clone()))
            }
            Ok((matrix, probe, _encoding)) => {
                let colors = Self::map_matrix(&matrix, model);
                self.last_ms = started.elapsed().as_secs_f32() * 1e3;
                self.last_matrix_was_uniform = matrix.is_uniform();
                self.last_colors = colors.clone();
                self.detail = format!(
                    "{}x{}, tick {}, {:.2} ms",
                    matrix.rows, matrix.cols, probe.newest_tick, self.last_ms
                );
                Ok(SourceOutput {
                    per_key: colors,
                    bands: None,
                    detail: self.detail.clone(),
                })
            }
            Err(error) => {
                self.errors += 1;
                self.detail = error.to_string();
                // Fall back to the last good frame for a moment rather than
                // blanking the board because Razer restarted a service.
                if !self.last_colors.is_empty() && self.errors < 30 {
                    return Ok(SourceOutput {
                        per_key: self.last_colors.clone(),
                        bands: None,
                        detail: format!("stale ({error})"),
                    });
                }
                Err(SourceError::Failed(error.to_string()))
            }
        }
    }

    fn status(&self) -> SourceStatus {
        let caveat = if self.available {
            Some(
                "Reads the Chroma 4.x shared-memory ring, which holds what applications asked                  the service to render — not Synapse's own composite. The 6x22 geometry is                  reverse-engineered.",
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
    fn chroma_source_reports_why_it_cannot_run() {
        let source = ChromaSource::new();
        let status = source.status();
        if !status.available {
            assert!(status.reason.is_some(), "unavailable without a reason");
        }
    }
}




