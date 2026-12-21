//! The bridge worker: one thread that owns the [`Bridge`] and nothing else.
//!
//! Why a dedicated thread with a hand-rolled loop instead of `tokio::spawn` per
//! frame: the frame loop must never be scheduled behind IPC work, and it must
//! never be starved by the UI. A plain thread with a `recv_timeout` does both,
//! and makes the timing obvious.

use bridge_core::config::Settings;
use bridge_core::engine::{Bridge, TickOutcome};
use bridge_core::{DeviceEntry, Preview, Request, Response, SessionProvider};
use device_models::DeviceModel;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::oneshot::Sender;

/// A wall-clock gap at least this long between loop iterations means the
/// process was suspended (sleep / Modern Standby), not merely busy.
const RESUME_GAP_THRESHOLD: Duration = Duration::from_secs(3);

fn looks_like_resume(gap: Duration) -> bool {
    gap >= RESUME_GAP_THRESHOLD
}

pub enum Command {
    /// Ask the worker to stop and join. Sent by the tray's Quit path.
    Stop,
    /// The system resumed from sleep (from a power broadcast). The wall-clock
    /// gap detector in the loop covers hosts without a tray as well.
    Resume,
    Request {
        request: Request,
        reply: Sender<Response>,
    },
}

/// What the worker needs from the outside world.
pub struct WorkerContext {
    pub settings: Settings,
    pub settings_dir: std::path::PathBuf,
    pub models: Vec<DeviceModel>,
    /// The ring the tracing layer writes into; the UI tails it over IPC.
    pub logs: crate::logbuf::LogBuffer,
    pub log_path: std::path::PathBuf,
    /// Shared with the tray icon, which polls it for the write-pause notice.
    pub tray_notice: crate::notice::TrayNotice,
}

pub struct Worker {
    bridge: Bridge,
    models: Vec<DeviceModel>,
    settings_dir: std::path::PathBuf,
    paused: bool,
    preview_cache: Option<Preview>,
    preview_seq: u64,
    logs: crate::logbuf::LogBuffer,
    log_path: std::path::PathBuf,
    chroma_cache: Option<(Instant, serde_json::Value)>,
    /// Last write-pause state announced to the log and the tray, so entering
    /// or leaving the pause is reported once instead of every frame.
    last_writes_paused: bool,
    tray_notice: crate::notice::TrayNotice,
}

impl Worker {
    pub fn new(context: WorkerContext) -> Self {
        let model = context
            .models
            .iter()
            .find(|model| model.id == context.settings.device.model_id)
            .or_else(|| {
                context
                    .models
                    .iter()
                    .find(|model| model.transport.is_mock())
            })
            .cloned()
            .unwrap_or_else(|| {
                device_models::builtin_models()
                    .expect("built-in models parse")
                    .remove(1)
            });

        let mut bridge = Bridge::new(model.clone(), context.settings.clone());
        if model.transport.is_mock() {
            bridge.set_session(Some(atk_hid::AtkSession::simulated(&model)));
            bridge.capture_original_light();
        } else {
            // Install the reopen strategy before the first open so a device
            // that is absent at start-up is retried in the background with
            // backoff instead of staying dead until someone restarts the host.
            bridge.install_session_provider(Box::new(HardwareSessionProvider {
                model: model.clone(),
                settings: context.settings.clone(),
            }));
            match open_hardware_session(&model, &context.settings) {
                Ok(session) => {
                    bridge.set_session(Some(session));
                    bridge.capture_original_light();
                    tracing::info!(model = %model.id, "hardware device opened at start-up");
                }
                Err(error) => {
                    tracing::warn!(%error, "hardware device was not opened at start-up");
                    bridge.report_connection_failure(Instant::now(), error);
                }
            }
        }

        Self {
            bridge,
            models: context.models,
            settings_dir: context.settings_dir,
            paused: false,
            preview_cache: None,
            preview_seq: 0,
            logs: context.logs,
            log_path: context.log_path,
            chroma_cache: None,
            last_writes_paused: false,
            tray_notice: context.tray_notice,
        }
    }

    /// Run until `Stop`.
    pub fn run(mut self, commands: Receiver<Command>) {
        tracing::info!(
            model = %self.bridge.model().id,
            source = ?self.bridge.settings().source.kind,
            "worker started"
        );

        let mut last_metrics = Instant::now();
        // The last gate refusal we logged, so a closed gate logs once.
        let mut last_refusal: Option<String> = None;
        // Log connection transitions once, not every retry attempt.
        let mut last_connected = self.bridge.is_connected();
        let mut last_wall = SystemTime::now();
        loop {
            // Drain commands without blocking the frame loop.
            loop {
                match commands.try_recv() {
                    Ok(Command::Stop) => {
                        tracing::info!("worker stopping");
                        if self.bridge.settings().general.release_on_exit {
                            if let Err(error) = self.bridge.release() {
                                tracing::warn!(%error, "could not release the board on exit");
                            }
                        }
                        return;
                    }
                    Ok(Command::Resume) => {
                        self.bridge.on_system_resume(Instant::now());
                    }
                    Ok(Command::Request { request, reply }) => {
                        let response = self.handle(request);
                        let _ = reply.send(response);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        tracing::warn!("command channel closed, worker exiting");
                        return;
                    }
                }
            }

            // The process was suspended: the loop's normal wait is at most a
            // few milliseconds, so a multi-second wall-clock gap can only mean
            // sleep or Modern Standby. Probe the handle before the next frame.
            let wall = SystemTime::now();
            if wall
                .duration_since(last_wall)
                .map(looks_like_resume)
                .unwrap_or(false)
            {
                tracing::info!("system resume detected from wall-clock gap");
                self.bridge.on_system_resume(Instant::now());
            }
            last_wall = wall;

            if !self.paused || self.bridge.status().bounded_test.active {
                match self.bridge.tick(Instant::now()) {
                    TickOutcome::Idle => {}
                    TickOutcome::Sent { .. }
                    | TickOutcome::Deferred { .. }
                    | TickOutcome::NoDevice => {}
                    // The gate refused. Logged once at the transition, not per
                    // frame, so a closed gate does not fill the ring buffer.
                    TickOutcome::OutputDisabled { reason } => {
                        if last_refusal.as_deref() != Some(reason.as_str()) {
                            tracing::warn!(%reason, "lighting output is disabled");
                            last_refusal = Some(reason);
                        }
                    }
                }

                // The bridge pauses colour writes after repeated HID failures
                // (another application may hold the keyboard). Announce the
                // transition once here and mirror it to the tray tooltip; the
                // per-frame Deferred outcomes are deliberately not logged.
                let writes_paused = self.bridge.writes_paused();
                if writes_paused != self.last_writes_paused {
                    if writes_paused {
                        let reason = self
                            .bridge
                            .status()
                            .last_error
                            .unwrap_or_else(|| bridge_core::engine::WRITE_PAUSE_REASON.into());
                        tracing::warn!(%reason, "lighting writes paused after repeated HID failures");
                        self.tray_notice
                            .set(Some(crate::notice::WRITES_PAUSED_TIP.into()));
                    } else {
                        tracing::info!("lighting writes resumed");
                        self.tray_notice.set(None);
                    }
                    self.last_writes_paused = writes_paused;
                }
            } else {
                // Paused means no frames, not no connection maintenance: keep
                // retrying discovery so resuming output does not find a dead
                // handle.
                self.bridge.maintain_connection(Instant::now());
            }

            let connected = self.bridge.is_connected();
            if connected != last_connected {
                if connected {
                    tracing::info!(
                        recoveries = self.bridge.status().recoveries,
                        "device session recovered; colour output continues"
                    );
                } else {
                    tracing::warn!(
                        error = self.bridge.connection_error().unwrap_or("device unavailable"),
                        "device disconnected; waiting for it to return"
                    );
                }
                last_connected = connected;
            }

            if last_metrics.elapsed() >= Duration::from_millis(500) {
                self.bridge.refresh_metrics();
                last_metrics = Instant::now();
            }

            // Sleep until the next frame is plausibly due. Never a fixed 1 ms
            // spin: on a 15 FPS target that would burn a core for nothing.
            let interval = self.bridge.scheduler().interval();
            let wait = interval
                .min(Duration::from_millis(16))
                .max(Duration::from_millis(1));
            match commands.recv_timeout(wait) {
                Ok(Command::Stop) => {
                    if self.bridge.settings().general.release_on_exit {
                        if let Err(error) = self.bridge.release() {
                            tracing::warn!(%error, "could not release the board on exit");
                        }
                    }
                    return;
                }
                Ok(Command::Resume) => {
                    self.bridge.on_system_resume(Instant::now());
                }
                Ok(Command::Request { request, reply }) => {
                    let response = self.handle(request);
                    let _ = reply.send(response);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn handle(&mut self, request: Request) -> Response {
        match request {
            Request::Hello { client, version } => {
                tracing::info!(%client, version, "client connected");
                Response::Hello {
                    version: bridge_core::ipc::PROTOCOL_VERSION,
                    host_version: bridge_core::VERSION.to_string(),
                }
            }
            Request::Status => Response::Status {
                status: self.status(),
                session_stats: self.bridge.session_stats(),
            },
            Request::Logs { since } => {
                let (entries, next) = self.logs.since(since, 400);
                Response::Logs { entries, next }
            }
            Request::SetAutostart { enabled } => {
                let (state, detail) = crate::autostart::set(enabled);
                tracing::info!(enabled = state, %detail, "autostart changed");
                Response::Autostart {
                    enabled: state,
                    detail,
                }
            }
            Request::LogPath => Response::LogPath {
                path: self.log_path.display().to_string(),
                directory: self
                    .log_path
                    .parent()
                    .map(|parent| parent.display().to_string())
                    .unwrap_or_default(),
                exists: self.log_path.is_file(),
            },
            Request::Preview => {
                let mut frame = lighting_engine::Frame::new(1, 1);
                if self
                    .bridge
                    .preview()
                    .take_if_newer(self.preview_seq, &mut frame)
                    .is_some()
                {
                    self.preview_seq = self.bridge.status().preview_seq;
                    self.preview_cache = Some(Preview::from_frame(
                        self.preview_seq,
                        &frame,
                        self.bridge.model(),
                        self.bridge.settings().device.is_simulated(),
                    ));
                }
                match &self.preview_cache {
                    Some(preview) => Response::Preview(Box::new(preview.clone())),
                    None => {
                        // No frame yet: hand back an empty layout so the UI can
                        // draw the keyboard instead of a blank panel.
                        let empty = lighting_engine::Frame::new(
                            if self.bridge.model().lighting.led_topology.planes() > 1 {
                                2
                            } else {
                                1
                            },
                            self.bridge.model().lighting.led_count as usize,
                        );
                        Response::Preview(Box::new(Preview::from_frame(
                            0,
                            &empty,
                            self.bridge.model(),
                            self.bridge.settings().device.is_simulated(),
                        )))
                    }
                }
            }
            Request::Settings => Response::Settings {
                json: serde_json::to_string_pretty(self.bridge.settings())
                    .unwrap_or_else(|_| "{}".into()),
            },
            Request::ApplySettings { settings } => {
                match serde_json::from_str::<Settings>(&settings) {
                    Ok(settings) => {
                        let settings = settings.migrate();
                        self.bridge.apply_settings(settings.clone());
                        let _ = settings.save(&self.settings_dir);
                        Response::Ok
                    }
                    Err(error) => Response::Error {
                        message: format!("settings rejected: {error}"),
                    },
                }
            }
            Request::SelectDevice {
                backend,
                model_id,
                hid_path,
            } => self.select_device(backend, &model_id, hid_path),
            Request::Scan => Response::Devices {
                devices: self.scan(),
            },
            Request::RefreshDeviceStatus => {
                self.bridge.refresh_status();
                Response::Status {
                    status: self.status(),
                    session_stats: self.bridge.session_stats(),
                }
            }
            Request::Release => match self.bridge.release() {
                Ok(message) => {
                    tracing::info!(%message, "released");
                    Response::Ok
                }
                Err(message) => Response::Error { message },
            },
            Request::CaptureBaseline => {
                self.bridge.capture_original_light();
                Response::Ok
            }
            Request::SetPaused { paused } => {
                self.paused = paused;
                if paused {
                    self.bridge.stop_bounded_test("paused by user");
                }
                Response::Ok
            }
            Request::VerifyDevice => match self.bridge.verify_device() {
                Ok(message) => {
                    tracing::info!(%message, "device verified (read-only)");
                    Response::Status {
                        status: self.status(),
                        session_stats: self.bridge.session_stats(),
                    }
                }
                Err(message) => Response::Error { message },
            },
            Request::StartBoundedTest { mode, duration_ms } => {
                match self.bridge.start_bounded_test(mode, duration_ms, Instant::now()) {
                    Ok(message) => {
                        tracing::info!(%message, "bounded hardware test started");
                        Response::Status {
                            status: self.status(),
                            session_stats: self.bridge.session_stats(),
                        }
                    }
                    Err(message) => Response::Error { message },
                }
            }
            Request::StopBoundedTest => {
                self.bridge.stop_bounded_test("stopped by user");
                tracing::info!("bounded hardware test stopped");
                Response::Status {
                    status: self.status(),
                    session_stats: self.bridge.session_stats(),
                }
            }
            Request::FlashRp2040 { uf2_path } => {
                let explicit = uf2_path.as_deref().map(std::path::Path::new);
                match bridge_core::rp2040_flash::flash_rp2040_auto(explicit) {
                    Ok(message) => {
                        tracing::info!(%message, "RP2040-Zero flashed");
                        Response::Ok
                    }
                    Err(message) => Response::Error { message },
                }
            }
            Request::HaFetchLights { url, token } => {
                match bridge_core::ha_sink::fetch_color_lights(&url, &token) {
                    Ok(lights) => Response::HaLights { lights },
                    Err(message) => Response::Error { message },
                }
            }
            Request::SetSource { kind } => {
                let mut settings = self.bridge.settings().clone();
                match serde_json::from_value::<bridge_core::SourceKind>(serde_json::Value::String(
                    kind,
                )) {
                    Ok(kind) => {
                        settings.source.kind = kind;
                        self.bridge.apply_settings(settings.clone());
                        let _ = settings.save(&self.settings_dir);
                        Response::Ok
                    }
                    Err(error) => Response::Error {
                        message: format!("unknown source: {error}"),
                    },
                }
            }
            Request::MockDisconnect { reconnect_after_ms } => {
                // Only meaningful for the simulator, and it must not pretend to
                // be a hardware feature.
                if !self.bridge.settings().device.is_simulated() {
                    return Response::Error {
                        message: "fault injection only applies to the simulated device".into(),
                    };
                }
                self.bridge.set_session(None);
                let model = self.bridge.model().clone();
                std::thread::sleep(Duration::from_millis(reconnect_after_ms.min(10_000)));
                self.bridge
                    .set_session(Some(atk_hid::AtkSession::simulated(&model)));
                self.bridge.capture_original_light();
                Response::Ok
            }
            Request::Diagnostics => Response::Diagnostics {
                json: self.diagnostics(),
            },
            Request::ChromaAccess => self.chroma_access(),
            Request::SetVirtualDevice { enabled } => self.set_virtual_device(enabled),
            Request::SetTopology { topology } => self.set_topology(&topology),
            Request::Shutdown => {
                // Release the board first, then hand the shutdown to `main`.
                // The old code exited the whole process from this thread, so the
                // frame loop, the capture device and the log buffer were all
                // abandoned mid-flight.
                if self.bridge.settings().general.release_on_exit {
                    let _ = self.bridge.release();
                }
                crate::shutdown::request("shutdown requested");
                Response::Ok
            }
        }
    }

    fn chroma_access(&mut self) -> Response {
        // The page polls every few seconds and the WinRT enumeration behind
        // this is the expensive part, so a snapshot is reused for a moment.
        if let Some((taken, value)) = &self.chroma_cache {
            if taken.elapsed() < Duration::from_secs(6) {
                return Response::ChromaAccess {
                    supported: true,
                    unavailable: None,
                    access: value.clone(),
                };
            }
        }
        let value = crate::chroma_access::snapshot();
        self.chroma_cache = Some((Instant::now(), value.clone()));
        Response::ChromaAccess {
            supported: true,
            unavailable: None,
            access: value,
        }
    }

    fn set_topology(&mut self, topology: &str) -> Response {
        match crate::chroma_access::set_topology(topology) {
            Ok(detail) => {
                self.chroma_cache = None;
                tracing::info!(%topology, %detail, "virtual LampArray topology changed");
                Response::Ok
            }
            Err(message) => Response::Error { message },
        }
    }
    fn set_virtual_device(&mut self, enabled: bool) -> Response {
        match crate::chroma_access::set_advertised(enabled) {
            Ok(detail) => {
                self.chroma_cache = None;
                tracing::info!(enabled, %detail, "virtual LampArray advertisement changed");
                Response::Ok
            }
            Err(message) => Response::Error { message },
        }
    }

    /// One place that assembles the status the UI sees.
    ///
    /// Autostart is a host fact rather than a bridge fact, so it is stamped on
    /// here instead of being threaded through the lighting engine.
    fn status(&self) -> bridge_core::BridgeStatus {
        let mut status = self.bridge.status();
        status.autostart = crate::autostart::is_enabled();
        status
    }

    fn select_device(
        &mut self,
        backend: String,
        model_id: &str,
        hid_path: Option<String>,
    ) -> Response {
        let Some(model) = self
            .models
            .iter()
            .find(|model| model.id == model_id)
            .cloned()
        else {
            return Response::Error {
                message: format!("unknown device model `{model_id}`"),
            };
        };

        let mut settings = self.bridge.settings().clone();
        settings.device.backend = if backend == "hardware" {
            "hardware".into()
        } else {
            "simulated".into()
        };
        settings.device.model_id = model.id.clone();
        settings.device.hid_path = hid_path.clone();

        if settings.device.is_simulated() {
            let mut bridge = Bridge::new(model.clone(), settings.clone());
            bridge.set_session(Some(atk_hid::AtkSession::simulated(&model)));
            bridge.capture_original_light();
            let _ = settings.save(&self.settings_dir);
            self.bridge = bridge;
            self.preview_cache = None;
            self.preview_seq = 0;
            return Response::Ok;
        }

        // Hardware path: open the requested collection, or the first match.
        let (found, error) = atk_hid::discovery::discover(std::slice::from_ref(&model));
        if let Some(error) = error {
            return Response::Error { message: error };
        }
        let Some(entry) = found.iter().find(|entry| {
            hid_path
                .as_deref()
                .map(|path| entry.candidate.path == path)
                .unwrap_or(true)
        }) else {
            return Response::Error {
                message: format!(
                    "no HID collection matches {} (VID 0x{:04x}, usage 0xFF60:0x61). \
                     The keyboard must be plugged in and not held by ATK HUB.",
                    model.display_name,
                    model.transport.vendor_id().unwrap_or(0)
                ),
            };
        };

        match atk_hid::AtkSession::open_real(
            &entry.candidate,
            bridge_core::engine::policy_for(&settings),
        ) {
            Ok(mut session) => {
                if let Err(error) = session.identify() {
                    return Response::Error {
                        message: format!("the board did not answer identification: {error}"),
                    };
                }
                if let Err(error) = session.verify_target() {
                    return Response::Error {
                        message: format!("the opened handle failed target verification: {error}"),
                    };
                }
                let mut bridge = Bridge::new(model.clone(), settings.clone());
                bridge.install_session_provider(Box::new(HardwareSessionProvider {
                    model: model.clone(),
                    settings: settings.clone(),
                }));
                bridge.set_session(Some(session));
                bridge.capture_original_light();
                // A real board is never allowed to look simulated.
                settings.device.backend = "hardware".into();
                let _ = settings.save(&self.settings_dir);
                self.bridge = bridge;
                self.preview_cache = None;
                self.preview_seq = 0;
                Response::Ok
            }
            Err(error) => Response::Error {
                message: format!("could not open the configuration collection: {error}"),
            },
        }
    }

    fn scan(&self) -> Vec<DeviceEntry> {
        let mut out = Vec::new();
        let (found, _error) = atk_hid::discovery::discover(&self.models);
        for entry in found {
            out.push(DeviceEntry {
                model_id: entry.model_id,
                name: entry.model_name,
                backend: "hardware".into(),
                simulated: false,
                vendor_id: entry.candidate.vendor_id,
                product_id: entry.candidate.product_id,
                usage_page: entry.candidate.usage_page,
                usage: entry.candidate.usage,
                product_string: entry.candidate.product,
                hid_path: Some(entry.candidate.path),
                matched_by_hint: entry.matched_by_hint,
            });
        }
        for model in &self.models {
            if let Some(simulated) = atk_hid::discovery::simulated(model) {
                out.push(DeviceEntry {
                    model_id: simulated.model_id,
                    name: simulated.model_name,
                    backend: "simulated".into(),
                    simulated: true,
                    vendor_id: 0,
                    product_id: 0,
                    usage_page: simulated.candidate.usage_page,
                    usage: simulated.candidate.usage,
                    product_string: simulated.candidate.product,
                    hid_path: None,
                    matched_by_hint: false,
                });
            }
        }
        out
    }

    fn diagnostics(&self) -> String {
        let status = self.bridge.status();
        let model = self.bridge.model();
        let report = serde_json::json!({
            "generatedAt": time_now_iso8601(),
            "hostVersion": bridge_core::VERSION,
            "bridge": status,
            "sessionStats": self.bridge.session_stats(),
            "deviceModel": {
                "id": model.id,
                "name": model.display_name,
                "capabilities": model.capability_report(),
                "pendingVerification": model.pending_verification,
            },
            "sourceStatus": self.bridge.source_status(),
            "settings": self.bridge.settings(),
            "chroma": chroma_backend::diagnostics(&chroma_backend::BroadcastConfig::default()),
            "capture": {
                "monitors": capture_backend::monitors(),
            },
        });
        serde_json::to_string_pretty(&report).unwrap_or_else(|error| {
            format!("{{\"error\":\"could not serialise the diagnostics report: {error}\"}}")
        })
    }
}

/// Local time as an ISO-8601 string, without pulling in a date crate.
fn time_now_iso8601() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("unix-epoch+{}s", now.as_secs())
}



/// Open the configured hardware board the same way `select-device` does:
/// discover the collection, open it, identify it, and re-verify the handle.
///
/// Used both at start-up and by [`HardwareSessionProvider`] after a busy
/// unplug or a system resume. Because a re-enumerated device may receive a
/// different interface path, the preferred path is tried first and any other
/// collection matching the model is accepted if the preferred one is gone.
fn open_hardware_session(
    model: &DeviceModel,
    settings: &Settings,
) -> Result<atk_hid::AtkSession, String> {
    let (found, error) = atk_hid::discovery::discover(std::slice::from_ref(model));
    if let Some(error) = error {
        return Err(error);
    }
    let wanted = settings.device.hid_path.as_deref();
    let entry = wanted
        .and_then(|path| found.iter().find(|entry| entry.candidate.path == path))
        .or_else(|| found.first())
        .ok_or_else(|| {
            format!(
                "no HID collection matches {} (VID 0x{:04x}, usage 0xFF60:0x61)",
                model.display_name,
                model.transport.vendor_id().unwrap_or(0)
            )
        })?;
    let mut session = atk_hid::AtkSession::open_real(
        &entry.candidate,
        bridge_core::engine::policy_for(settings),
    )
    .map_err(|error| format!("could not open the configuration collection: {error}"))?;
    session
        .identify()
        .map_err(|error| format!("the board did not answer identification: {error}"))?;
    session
        .verify_target()
        .map_err(|error| format!("the opened handle failed target verification: {error}"))?;
    Ok(session)
}

/// Reopens the hardware collection on demand for the bridge's reconnect state
/// machine. Holds the same model/settings the worker was configured with and
/// stays current when settings are applied.
struct HardwareSessionProvider {
    model: DeviceModel,
    settings: Settings,
}

impl SessionProvider for HardwareSessionProvider {
    fn reopen(&mut self) -> Result<atk_hid::AtkSession, String> {
        open_hardware_session(&self.model, &self.settings)
    }

    fn update_settings(&mut self, settings: &Settings) {
        self.settings = settings.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multi_second_wall_clock_gap_looks_like_a_resume() {
        assert!(!looks_like_resume(Duration::from_millis(16)));
        assert!(!looks_like_resume(Duration::from_millis(999)));
        assert!(looks_like_resume(Duration::from_secs(3)));
        assert!(looks_like_resume(Duration::from_secs(60)));
    }
}



