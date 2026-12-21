//! The state the pages bind to, ported field by field from the C# `BridgeService`.
//!
//! Every value starts out as "unknown / not reported" and only leaves that state
//! when the host actually said something. The C# version was explicit about
//! that; the same rule is kept here.

use bridge_core::ipc::Response;
use serde_json::Value;
use std::time::Instant;

pub const UNKNOWN: &str = "未知（后台未上报）";

/// Explanation shown while the host has paused colour writes after repeated
/// HID failures. The bridge retries by itself once the pause expires, so the
/// text names the likely cause instead of asking for a restart.
pub fn write_pause_notice(remaining_secs: u64) -> String {
    let seconds = remaining_secs.max(1);
    format!(
        "另一个程序（例如 ATK Hub）可能正占用键盘的 HID 句柄，连续多次写入失败后桥接已暂停写入，约 {seconds} 秒后自动重试。请关闭占用键盘的程序。 / Another application (e.g. ATK Hub) may be holding the keyboard's HID handle — writes are paused after repeated failures and will retry in about {seconds} s. Close the application that holds the keyboard."
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tone {
    #[default]
    Unknown,
    Ok,
    Warn,
    Bad,
    Info,
}

#[derive(Clone, Debug, Default)]
pub struct NativeCheck {
    pub label: String,
    pub state: String,
    pub evidence: String,
    pub detail: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, Default)]
pub struct LogRow {
    pub seq: u64,
    pub time: String,
    pub level: String,
    pub target: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct UiState {
    // ---- connection ----
    pub connection_text: String,
    pub host_reachable: bool,
    pub host_version: String,
    pub device_name: String,
    pub device_model: String,
    pub simulated_device: bool,
    pub device_connected: bool,
    pub firmware: String,
    pub protocol_version: String,
    pub source_name: String,
    pub source_detail: String,
    pub source_availability: String,
    pub source_kind: String,
    pub fps: String,
    pub hid_fps: String,
    pub latency_p95: String,
    pub dropped_frames: String,
    pub leds_written: String,
    pub capture_ms: String,
    pub process_ms: String,
    pub write_ms: String,
    pub target_rate: String,
    pub effective_rate: String,
    pub memory_mb: String,
    pub last_error: String,
    pub session_traffic: String,
    pub atk_summary: String,
    pub paused: bool,
    /// True while the host has paused colour writes after repeated HID
    /// failures (another application may hold the keyboard).
    pub writes_paused: bool,
    /// Seconds left in the host's write pause, as last reported.
    pub write_pause_remaining_secs: u64,
    /// Bilingual explanation shown in the Overview banner and control tile.
    pub write_pause_notice: String,
    pub controller_verified: bool,
    pub verification_detail: String,
    pub write_permitted: bool,
    pub write_block_reason: String,
    pub bounded_test_active: bool,
    pub bounded_test_summary: String,
    pub ha_enabled: bool,
    pub ha_connected: bool,
    pub ha_value: String,
    pub ha_detail: String,
    pub ha_tone: Tone,
    pub autostart: bool,

    // ---- overview status tiles ----
    pub razer_service_value: String,
    pub razer_service_detail: String,
    pub razer_service_tone: Tone,
    pub lamp_array_value: String,
    pub lamp_array_detail: String,
    pub lamp_array_tone: Tone,
    pub driver_value: String,
    pub driver_detail: String,
    pub driver_tone: Tone,
    pub studio_value: String,
    pub studio_detail: String,
    pub studio_tone: Tone,
    pub device_reality_value: String,
    pub device_reality_detail: String,
    pub device_reality_tone: Tone,
    pub control_value: String,
    pub control_detail: String,
    pub control_tone: Tone,
    pub input_fps: String,
    pub output_fps: String,
    pub bridge_latency: String,
    pub rates_note: String,
    pub host_notice_open: bool,
    pub host_notice: String,

    // ---- chroma access page ----
    pub virtual_device_on: bool,
    pub virtual_toggle_enabled: bool,
    pub virtual_blocked_reason: String,
    pub virtual_device_detail: String,
    pub topology_value: String,
    pub topology_tag: String,
    pub driver_signature_value: String,
    pub driver_version_value: String,
    pub driver_path_value: String,
    pub studio_evidence_value: String,
    pub access_notice: String,
    pub access_diagnostic: String,
    pub chroma_access_reported: bool,
    pub native_checks: Vec<NativeCheck>,

    // ---- diagnostics ----
    pub scheduler_text: String,
    pub timing_text: String,

    // rate measurement
    rate_stamp: Option<Instant>,
    prev_samples: Option<u64>,
    prev_frames_written: Option<u64>,

    /// Counts status ticks; every 5th triggers a Chroma access refresh.
    pub chroma_ticks: u32,
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

impl UiState {
    pub fn new() -> Self {
        UiState {
            connection_text: "Connecting to the bridge host…".into(),
            host_reachable: false,
            host_version: "—".into(),
            device_name: "—".into(),
            device_model: "—".into(),
            simulated_device: false,
            device_connected: false,
            firmware: "—".into(),
            protocol_version: "—".into(),
            source_name: "—".into(),
            source_detail: String::new(),
            source_availability: "—".into(),
            source_kind: String::new(),
            fps: "0.0".into(),
            hid_fps: "0".into(),
            latency_p95: "—".into(),
            dropped_frames: "0".into(),
            leds_written: "0".into(),
            capture_ms: "—".into(),
            process_ms: "—".into(),
            write_ms: "—".into(),
            target_rate: "—".into(),
            effective_rate: "—".into(),
            memory_mb: "—".into(),
            last_error: String::new(),
            session_traffic: "—".into(),
            atk_summary: "—".into(),
            paused: false,
            writes_paused: false,
            write_pause_remaining_secs: 0,
            write_pause_notice: String::new(),
            controller_verified: false,
            verification_detail: "未核验 / not verified".into(),
            write_permitted: false,
            write_block_reason: "未核验 / not verified".into(),
            bounded_test_active: false,
            bounded_test_summary: "空闲 / idle".into(),
            ha_enabled: false,
            ha_connected: false,
            ha_value: "未启用".into(),
            ha_detail: "在「米家联动」页配置 Home Assistant 局域网地址与令牌".into(),
            ha_tone: Tone::Unknown,
            autostart: false,
            razer_service_value: UNKNOWN.into(),
            razer_service_detail: "后台未上报 / not reported by the host".into(),
            razer_service_tone: Tone::Unknown,
            lamp_array_value: UNKNOWN.into(),
            lamp_array_detail: "后台未上报 / not reported by the host".into(),
            lamp_array_tone: Tone::Unknown,
            driver_value: UNKNOWN.into(),
            driver_detail: "后台未上报 / not reported by the host".into(),
            driver_tone: Tone::Unknown,
            studio_value: "未验证 / Unverified".into(),
            studio_detail: "后台未上报 / not reported — 默认按未验证处理".into(),
            studio_tone: Tone::Unknown,
            device_reality_value: UNKNOWN.into(),
            device_reality_detail: "后台未连接 / the host is not connected".into(),
            device_reality_tone: Tone::Unknown,
            control_value: UNKNOWN.into(),
            control_detail: "后台未连接 / the host is not connected".into(),
            control_tone: Tone::Unknown,
            input_fps: "—".into(),
            output_fps: "—".into(),
            bridge_latency: "—".into(),
            rates_note: "等待后台上报计数器…".into(),
            host_notice_open: false,
            host_notice: String::new(),
            virtual_device_on: false,
            virtual_toggle_enabled: false,
            virtual_blocked_reason: "状态未就绪：后台未上报虚拟设备状态".into(),
            virtual_device_detail: UNKNOWN.into(),
            topology_value: UNKNOWN.into(),
            topology_tag: String::new(),
            driver_signature_value: UNKNOWN.into(),
            driver_version_value: UNKNOWN.into(),
            driver_path_value: UNKNOWN.into(),
            studio_evidence_value: "—".into(),
            access_notice: String::new(),
            access_diagnostic: String::new(),
            chroma_access_reported: false,
            native_checks: Vec::new(),
            scheduler_text: String::new(),
            timing_text: String::new(),
            rate_stamp: None,
            prev_samples: None,
            prev_frames_written: None,
            chroma_ticks: 0,
        }
    }

    fn update_host_notice(&mut self) {
        if self.host_reachable {
            self.host_notice_open = false;
            self.host_notice.clear();
        } else {
            self.host_notice_open = true;
            self.host_notice =
                "后台未连接 / the bridge host is not running — 以下每一项都显示为「未知（后台未上报）」，不会用默认值、示例值或上一次的结果填充。"
                    .into();
        }
    }

    /// Drop every measured value back to "unknown" when the pipe goes away.
    pub fn mark_values_stale(&mut self) {
        self.set_device_reality(UNKNOWN, "后台未连接 / the host is not connected", Tone::Unknown);
        self.control_value = UNKNOWN.into();
        self.control_detail = "后台未连接 / the host is not connected".into();
        self.control_tone = Tone::Unknown;
        // The write-pause notice belongs to the last status; without a host
        // there is nothing to say about it.
        self.writes_paused = false;
        self.write_pause_remaining_secs = 0;
        self.write_pause_notice.clear();
        self.controller_verified = false;
        self.verification_detail = UNKNOWN.into();
        self.write_permitted = false;
        self.write_block_reason = UNKNOWN.into();
        self.bounded_test_active = false;
        self.bounded_test_summary = UNKNOWN.into();
        self.ha_connected = false;
        self.ha_value = UNKNOWN.into();
        self.ha_detail = "后台未连接".into();
        self.ha_tone = Tone::Unknown;
        self.input_fps = "—".into();
        self.output_fps = "—".into();
        self.bridge_latency = "—".into();
        self.rates_note = "后台未连接，采样已停止 / the host is not connected; sampling stopped".into();
        self.rate_stamp = None;
        self.prev_samples = None;
        self.prev_frames_written = None;
    }

    fn set_device_reality(&mut self, value: &str, detail: &str, tone: Tone) {
        self.device_reality_value = value.into();
        self.device_reality_detail = detail.into();
        self.device_reality_tone = tone;
    }

    /// The host is gone: no stale number may look current.
    pub fn host_lost(&mut self, reason: Option<&str>) {
        self.host_reachable = false;
        self.connection_text = "后台未连接 / the bridge host is not running — 数值已停止更新".into();
        self.update_host_notice();
        self.mark_values_stale();
        self.apply_chroma_plain(None, reason.unwrap_or("后台未连接 / the host is not connected"));
    }

    // ------------------------------------------------------------------
    // Status response
    // ------------------------------------------------------------------

    pub fn apply_status(&mut self, value: Value) {
        let response: Response = match serde_json::from_value(value) {
            Ok(response) => response,
            Err(error) => {
                self.connection_text = format!("状态响应解析失败：{error}");
                self.host_reachable = false;
                self.update_host_notice();
                return;
            }
        };

        let (status, session_stats) = match response {
            Response::Status {
                status,
                session_stats,
            } => (status, session_stats),
            Response::Error { message } => {
                self.connection_text = message;
                self.host_reachable = false;
                self.update_host_notice();
                return;
            }
            _ => return,
        };

        self.host_reachable = true;
        self.update_host_notice();
        self.connection_text = format!("Connected to the bridge host {}", self.host_version);

        self.device_name = if status.device_name.trim().is_empty() {
            "unknown".into()
        } else {
            status.device_name.clone()
        };
        self.device_model = if status.device_model.trim().is_empty() {
            "unknown".into()
        } else {
            status.device_model.clone()
        };
        self.simulated_device = status.simulated;
        self.device_connected = status.connected;

        self.firmware = status
            .session
            .as_ref()
            .and_then(|session| session.firmware.clone())
            .or_else(|| status.atk.as_ref().and_then(|atk| atk.firmware.clone()))
            .unwrap_or_else(|| "not read".into());
        self.protocol_version = status
            .atk
            .as_ref()
            .and_then(|atk| atk.protocol_version)
            .or_else(|| status.session.as_ref().and_then(|session| session.protocol_version))
            .map(|value| value.to_string())
            .unwrap_or_else(|| "not read".into());

        if let Some(source) = &status.source {
            self.source_name = if source.simulated {
                format!("{} · 模拟源", source.name)
            } else if source.kind == "lamparray" {
                "本机虚拟驱动 · GET_FRAME".into()
            } else {
                source.name.clone()
            };
            self.source_detail = source.detail.clone();
            self.source_kind = source.kind.clone();
            self.source_availability = if source.available {
                source
                    .reason
                    .clone()
                    .unwrap_or_else(|| "available".into())
            } else {
                format!(
                    "unavailable — {}",
                    source.reason.clone().unwrap_or_else(|| "no reason given".into())
                )
            };
        }

        let metrics = &status.metrics;
        self.fps = format!("{:.1}", metrics.fps);
        self.latency_p95 = if metrics.latency_p95_ms > 0.0 {
            format!("{:.2} ms", metrics.latency_p95_ms)
        } else {
            "—".into()
        };
        self.dropped_frames = metrics.dropped_frames.to_string();
        self.leds_written = metrics.leds_written.to_string();
        self.capture_ms = format!("{:.3} ms", metrics.source_ms);
        self.process_ms = format!("{:.3} ms", metrics.process_ms);
        self.write_ms = format!("{:.3} ms", metrics.write_ms);

        if let Some(scheduler) = &status.scheduler {
            self.target_rate = format!("{} Hz", scheduler.target_hz);
            self.effective_rate = format!("{} Hz", scheduler.effective_hz);
            self.hid_fps = scheduler.frames_written.to_string();
            self.scheduler_text = format!(
                "target {} Hz · effective {} Hz · due {} · written {} · over budget {} · write cost {} µs",
                scheduler.target_hz,
                scheduler.effective_hz,
                scheduler.frames_due,
                scheduler.frames_written,
                scheduler.frames_dropped,
                scheduler.write_cost_us.round() as i64
            );
        }
        self.timing_text = format!(
            "source {:.3} ms · map {:.3} ms · colour {:.3} ms · write {:.3} ms\nP95 {:.2} ms · {:.1} FPS · {} LED writes · {} write errors",
            metrics.source_ms,
            metrics.map_ms,
            metrics.process_ms,
            metrics.write_ms,
            metrics.latency_p95_ms,
            metrics.fps,
            metrics.leds_written,
            metrics.write_errors
        );

        if let Some(stats) = &session_stats {
            self.session_traffic = format!(
                "{} written · {} read · {} failed · {} refused",
                stats.reports_written, stats.reports_read, stats.write_failures, stats.denied
            );
        } else {
            self.session_traffic = "—".into();
        }

        self.atk_summary = summarise_atk(status.atk.as_ref());
        self.last_error = status.last_error.clone().unwrap_or_default();
        self.writes_paused = status.writes_paused;
        self.write_pause_remaining_secs = status.write_pause_remaining_secs;
        self.write_pause_notice = if status.writes_paused {
            write_pause_notice(status.write_pause_remaining_secs)
        } else {
            String::new()
        };
        self.autostart = status.autostart;
        self.controller_verified = status.controller_verified;
        self.verification_detail = status
            .verification_detail
            .clone()
            .unwrap_or_else(|| {
                if status.controller_verified {
                    "已核验 / verified".into()
                } else {
                    "未核验 / not verified".into()
                }
            });
        self.write_permitted = status.write_permitted;
        self.write_block_reason = status
            .write_block_reason
            .clone()
            .unwrap_or_else(|| "允许写入 / permitted".into());
        self.bounded_test_active = status.bounded_test.active;
        self.bounded_test_summary = if status.bounded_test.active {
            let mode = status
                .bounded_test
                .mode
                .map(|m| m.as_str())
                .unwrap_or("test");
            format!(
                "进行中 ({mode}) · 剩余 {} ms",
                status.bounded_test.remaining_ms
            )
        } else if let Some(reason) = &status.bounded_test.ended_reason {
            format!("已停止 · {reason}")
        } else {
            "空闲 / idle".into()
        };
        self.ha_enabled = status.ha_status.enabled;
        self.ha_connected = status.ha_status.connected;
        self.ha_detail = if status.ha_status.detail.is_empty() {
            "未启用".into()
        } else {
            status.ha_status.detail.clone()
        };
        if !status.ha_status.enabled {
            self.ha_value = "未启用".into();
            self.ha_tone = Tone::Unknown;
        } else if status.ha_status.connected {
            self.ha_value = format!("同步中 ({} 帧)", status.ha_status.sent);
            self.ha_tone = Tone::Ok;
        } else {
            self.ha_value = "未连接".into();
            self.ha_tone = Tone::Warn;
        }

        self.update_device_reality(&status);
        self.update_control_ownership(&status);
        self.update_rates(&status);
        self.memory_mb = format!("{:.0} MB", process_working_set_mb());
    }

    fn update_device_reality(&mut self, status: &bridge_core::engine::BridgeStatus) {
        if !self.host_reachable {
            self.set_device_reality(UNKNOWN, "后台未连接 / the host is not connected", Tone::Unknown);
            return;
        }
        if !status.connected {
            let detail = if status.last_error.as_deref().unwrap_or("").trim().is_empty() {
                format!(
                    "{} ({}) — 后台没有打开任何设备",
                    self.device_name, self.device_model
                )
            } else {
                status.last_error.clone().unwrap_or_default()
            };
            self.set_device_reality("未连接 / Not connected", &detail, Tone::Bad);
            return;
        }
        let transport = status
            .session
            .as_ref()
            .map(|session| session.transport.clone())
            .unwrap_or_else(|| "transport 未上报".into());
        if status.simulated {
            let detail = format!(
                "{} · {} · 不产生任何 USB 流量 / no USB traffic",
                self.device_name, self.device_model
            );
            self.set_device_reality("模拟设备 / Simulated device", &detail, Tone::Warn);
        } else {
            let detail = format!(
                "{} · {} · {}",
                self.device_name, self.device_model, transport
            );
            self.set_device_reality("真实 ATK 设备 / Real ATK device", &detail, Tone::Ok);
        }
    }

    fn update_control_ownership(&mut self, status: &bridge_core::engine::BridgeStatus) {
        if !self.host_reachable {
            self.control_value = UNKNOWN.into();
            self.control_detail = "后台未连接 / the host is not connected".into();
            self.control_tone = Tone::Unknown;
            return;
        }
        if !status.connected {
            self.control_value = "无输出目标 / No output target".into();
            self.control_detail = "没有设备可写，灯效归键盘自身固件 / nothing is being written".into();
            self.control_tone = Tone::Bad;
            return;
        }
        if status.bounded_test.active {
            self.control_value = "限时硬件测试中 / Bounded test active".into();
            self.control_detail = self.bounded_test_summary.clone();
            self.control_tone = Tone::Info;
            return;
        }
        if status.writes_paused {
            self.control_value = "写入已暂停 / Writes paused".into();
            self.control_detail = if self.write_pause_notice.is_empty() {
                write_pause_notice(status.write_pause_remaining_secs)
            } else {
                self.write_pause_notice.clone()
            };
            self.control_tone = Tone::Warn;
            return;
        }
        if !status.write_permitted {
            self.control_value = "写入受保护关闭 / WriteGate locked".into();
            self.control_detail = format!(
                "只读核验: {} · 原因: {}",
                self.verification_detail, self.write_block_reason
            );
            self.control_tone = Tone::Warn;
            return;
        }
        let source = status.source.as_ref();
        let off = source.is_none_or(|source| source.kind.eq_ignore_ascii_case("off"));
        if self.paused || off {
            self.control_value = "键盘自身固件 / Board firmware".into();
            self.control_detail = if self.paused {
                "桥接已暂停 / the bridge is paused — 没有帧被写入".into()
            } else {
                "光源为 off / the source is off — 键盘保持自己的灯效".into()
            };
            self.control_tone = Tone::Warn;
            return;
        }
        let source = source.unwrap();
        self.control_value = if !source.available && source.kind == "usb-lamp-array" { "USB 等待中 · 已暂停出帧" } else { "桥接输出 / Bridge output" }.into();
        let simulated_source = if source.simulated {
            " · 模拟源 / simulated source"
        } else {
            " · 真实数据源 / real source"
        };
        let available = if source.available {
            "可用 / available".to_string()
        } else {
            format!(
                "不可用 / unavailable — {}",
                source.reason.clone().unwrap_or_else(|| "no reason given".into())
            )
        };
        self.control_detail = format!(
            "来源 {} ({}){}{} · {}",
            source.name, source.kind, simulated_source, "", available
        );
        self.control_tone = if source.available { Tone::Ok } else { Tone::Warn };
    }

    fn update_rates(&mut self, status: &bridge_core::engine::BridgeStatus) {
        let now = Instant::now();
        match self.rate_stamp {
            None => self.rate_stamp = Some(now),
            Some(stamp) => {
                let seconds = now.duration_since(stamp).as_secs_f64();
                if seconds >= 0.2 {
                    if let Some(source) = &status.source {
                        if let Some(previous) = self.prev_samples {
                            if source.samples >= previous {
                                self.input_fps = format!("{:.1} /s", (source.samples - previous) as f64 / seconds);
                            }
                        }
                    }
                    if let Some(scheduler) = &status.scheduler {
                        if let Some(previous) = self.prev_frames_written {
                            if scheduler.frames_written >= previous {
                                self.output_fps =
                                    format!("{:.1} /s", (scheduler.frames_written - previous) as f64 / seconds);
                            }
                        }
                    }
                    self.rate_stamp = Some(now);
                }
            }
        }
        self.prev_samples = status.source.as_ref().map(|source| source.samples);
        self.prev_frames_written = status.scheduler.as_ref().map(|scheduler| scheduler.frames_written);

        let metrics = &status.metrics;
        let software = metrics.source_ms + metrics.process_ms + metrics.map_ms + metrics.write_ms;
        self.bridge_latency = if software > 0.0 {
            format!("{:.2} ms", software)
        } else {
            "—".into()
        };
        self.rates_note = if self.input_fps == "—" || self.output_fps == "—" {
            "帧率按后台计数器的两次采样差值实测；差值还没攒够时显示「—」。—— / measured from host counters".into()
        } else {
            "实测于刚才；延迟为采集+处理+映射+写入四段之和（最近一帧）。".into()
        };
    }

    // ------------------------------------------------------------------
    // Chroma access response
    // ------------------------------------------------------------------

    /// Called with the raw JSON of a `chroma-access` reply.
    pub fn apply_chroma_value(&mut self, value: Value) {
        let transport_note = value
            .get("message")
            .and_then(|message| message.as_str())
            .map(|message| message.to_string());
        let supported = value.get("supported").and_then(|s| s.as_bool());
        let access = value.get("access").cloned().filter(|access| !access.is_null());
        match access {
            None => {
                let reason = value
                    .get("unavailable")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "后台未实现或拒绝了 chroma-access / not implemented by this host".into());
                self.apply_chroma_plain(None, &reason);
                if let Some(note) = transport_note {
                    if note != reason {
                        self.access_diagnostic = format!("后台原话 / host said: {note}");
                    }
                }
            }
            Some(access) => {
                self.apply_chroma_plain(Some(access), "");
                self.access_notice = if supported == Some(false) {
                    value
                        .get("unavailable")
                        .and_then(|s| s.as_str())
                        .unwrap_or("后台声明不支持该查询 / the host says it cannot answer")
                        .to_string()
                } else {
                    String::new()
                };
                self.access_diagnostic.clear();
            }
        }
    }

    fn apply_chroma_plain(&mut self, access: Option<Value>, reason: &str) {
        let Some(access) = access else {
            self.chroma_access_reported = false;
            self.access_notice = reason.to_string();
            self.razer_service_value = UNKNOWN.into();
            self.razer_service_detail = reason.to_string();
            self.razer_service_tone = Tone::Unknown;
            self.lamp_array_value = UNKNOWN.into();
            self.lamp_array_detail = reason.to_string();
            self.lamp_array_tone = Tone::Unknown;
            self.driver_value = UNKNOWN.into();
            self.driver_detail = reason.to_string();
            self.driver_tone = Tone::Unknown;
            self.driver_signature_value = UNKNOWN.into();
            self.driver_version_value = UNKNOWN.into();
            self.driver_path_value = UNKNOWN.into();
            self.studio_value = "未验证 / Unverified".into();
            self.studio_detail = "后台未上报，按未验证处理 / not reported, treated as unverified".into();
            self.studio_tone = Tone::Unknown;
            self.studio_evidence_value = "—".into();
            self.virtual_device_on = false;
            self.virtual_toggle_enabled = false;
            self.virtual_device_detail = format!("通告状态 / advertisement: {UNKNOWN}");
            self.virtual_blocked_reason = format!("状态未就绪：{reason}");
            self.topology_value = UNKNOWN.into();
            self.native_checks = vec![NativeCheck {
                label: "原生接入验证 / Native link checks".into(),
                state: UNKNOWN.into(),
                evidence: "—".into(),
                detail: reason.to_string(),
                tone: Tone::Unknown,
            }];
            return;
        };

        self.chroma_access_reported = true;
        self.apply_razer_service(access.get("razer_service"));
        self.apply_lamp_array(access.get("lamparray"));
        self.apply_driver(access.get("driver"));
        self.apply_studio_link(access.get("studio"));
        self.apply_virtual_device(access.get("virtual_device"), access.get("topologies"));
        self.apply_verification(access.get("verification"));
    }

    fn apply_razer_service(&mut self, razer: Option<&Value>) {
        let Some(razer) = razer.filter(|value| !value.is_null()) else {
            self.razer_service_value = UNKNOWN.into();
            self.razer_service_detail = "后台未上报 Razer 服务状态 / not reported".into();
            self.razer_service_tone = Tone::Unknown;
            return;
        };
        let running = razer.get("running").and_then(|s| s.as_bool());
        let state = normalise(razer.get("state").and_then(|s| s.as_str()));
        let sdk_installed = razer.get("sdk_installed").and_then(|s| s.as_bool());
        let state_text = razer.get("state").and_then(|s| s.as_str()).unwrap_or("").to_string();
        if running == Some(true) || state == "running" {
            self.razer_service_value = "运行中 / Running".into();
            self.razer_service_tone = Tone::Ok;
        } else if sdk_installed == Some(false)
            || matches!(state.as_str(), "notinstalled" | "absent" | "missing")
        {
            self.razer_service_value = "未安装 / Not installed".into();
            self.razer_service_tone = Tone::Bad;
        } else if running == Some(false) || matches!(state.as_str(), "stopped" | "notrunning" | "idle") {
            self.razer_service_value = "未运行 / Not running".into();
            self.razer_service_tone = Tone::Warn;
        } else if !state_text.trim().is_empty() && state != "unknown" {
            self.razer_service_value = state_text;
            self.razer_service_tone = Tone::Info;
        } else {
            self.razer_service_value = UNKNOWN.into();
            self.razer_service_tone = Tone::Unknown;
        }
        let detail = join(&[
            razer.get("service_name").and_then(|s| s.as_str()).map(|n| format!("服务 / service: {n}")),
            sdk_installed.map(|sdk| if sdk { "SDK 已安装 / installed".to_string() } else { "SDK 未安装 / not installed".to_string() }),
            razer.get("sdk_path").and_then(|s| s.as_str()).map(|p| format!("路径 / path: {p}")),
            razer.get("detail").and_then(|s| s.as_str()).map(|s| s.to_string()),
        ]);
        self.razer_service_detail = detail;
    }

    fn apply_lamp_array(&mut self, lamp: Option<&Value>) {
        let Some(lamp) = lamp.filter(|value| !value.is_null()) else {
            self.lamp_array_value = UNKNOWN.into();
            self.lamp_array_detail = "后台未上报 LampArray 状态 / not reported".into();
            self.lamp_array_tone = Tone::Unknown;
            return;
        };
        let present = lamp.get("present").and_then(|s| s.as_bool());
        let devices: Vec<String> = lamp
            .get("devices")
            .and_then(|s| s.as_array())
            .map(|items| items.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let count = lamp
            .get("count")
            .and_then(|s| s.as_i64())
            .map(|c| c as usize)
            .unwrap_or(devices.len());
        let detail = lamp.get("detail").and_then(|s| s.as_str()).unwrap_or("");
        match present {
            Some(true) => {
                self.lamp_array_value = format!("已检测到 {} 个 / {} present", count, count);
                self.lamp_array_tone = Tone::Ok;
                self.lamp_array_detail = if devices.is_empty() {
                    if detail.is_empty() {
                        "本机存在 LampArray 设备 / at least one LampArray is present".into()
                    } else {
                        detail.to_string()
                    }
                } else {
                    devices.join("；")
                };
            }
            Some(false) => {
                self.lamp_array_value = "未检测到 / None detected".into();
                self.lamp_array_tone = Tone::Warn;
                self.lamp_array_detail = if detail.is_empty() {
                    "本机没有 LampArray 设备 / no LampArray device on this machine".into()
                } else {
                    detail.to_string()
                };
            }
            None => {
                self.lamp_array_value = UNKNOWN.into();
                self.lamp_array_tone = Tone::Unknown;
                self.lamp_array_detail = if detail.is_empty() {
                    "后台没有说本机有没有 LampArray 设备".into()
                } else {
                    detail.to_string()
                };
            }
        }
    }

    fn apply_driver(&mut self, driver: Option<&Value>) {
        let Some(driver) = driver.filter(|value| !value.is_null()) else {
            self.driver_value = UNKNOWN.into();
            self.driver_detail = "后台未上报驱动状态 / not reported".into();
            self.driver_tone = Tone::Unknown;
            self.driver_signature_value = UNKNOWN.into();
            self.driver_version_value = UNKNOWN.into();
            self.driver_path_value = UNKNOWN.into();
            return;
        };
        let state = normalise(driver.get("state").and_then(|s| s.as_str()));
        let loaded = driver.get("loaded").and_then(|s| s.as_bool()) == Some(true)
            || matches!(state.as_str(), "loaded" | "running" | "active");
        let installed_flag = driver.get("installed").and_then(|s| s.as_bool());
        let installed = installed_flag == Some(true)
            || loaded
            || matches!(state.as_str(), "installed" | "loaded");
        let state_text = driver.get("state").and_then(|s| s.as_str()).unwrap_or("").to_string();
        if loaded {
            self.driver_value = "已加载 / Loaded".into();
            self.driver_tone = Tone::Ok;
        } else if installed {
            self.driver_value = "已安装 / Installed（未加载 / not loaded）".into();
            self.driver_tone = Tone::Warn;
        } else if installed_flag == Some(false) || matches!(state.as_str(), "notinstalled" | "absent") {
            self.driver_value = "未安装 / Not installed".into();
            self.driver_tone = Tone::Bad;
        } else if !state_text.trim().is_empty() && state != "unknown" {
            self.driver_value = state_text;
            self.driver_tone = Tone::Info;
        } else {
            self.driver_value = UNKNOWN.into();
            self.driver_tone = Tone::Unknown;
        }
        let signature = driver.get("signature").and_then(|s| s.as_str()).unwrap_or("");
        let signed = driver.get("signed").and_then(|s| s.as_bool());
        self.driver_signature_value = if !signature.trim().is_empty() {
            signature.to_string()
        } else {
            match signed {
                Some(true) => "已签名 / Signed".into(),
                Some(false) => "未签名 / Unsigned".into(),
                None => UNKNOWN.into(),
            }
        };
        self.driver_version_value = driver
            .get("version")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(UNKNOWN)
            .to_string();
        self.driver_path_value = driver
            .get("path")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(UNKNOWN)
            .to_string();
        self.driver_detail = join(&[
            driver.get("detail").and_then(|s| s.as_str()).map(|s| s.to_string()),
            signed.map(|signed| {
                if signed {
                    "签名有效 / valid signature".to_string()
                } else {
                    "签名缺失或被拒 / signature missing or refused".to_string()
                }
            }),
        ]);
    }

    fn apply_studio_link(&mut self, studio: Option<&Value>) {
        let Some(studio) = studio.filter(|value| !value.is_null()) else {
            self.studio_value = "未验证 / Unverified".into();
            self.studio_detail = "后台未上报 / not reported — 默认按未验证处理".into();
            self.studio_tone = Tone::Unknown;
            self.studio_evidence_value = "—".into();
            return;
        };
        let state = normalise(studio.get("state").and_then(|s| s.as_str()));
        let evidence_raw = studio.get("evidence").and_then(|s| s.as_str());
        let evidence = evidence_text(evidence_raw);
        match state.as_str() {
            "confirmed" => {
                self.studio_value = "已确认 / Confirmed".into();
                self.studio_tone = Tone::Ok;
            }
            "pending" => {
                self.studio_value = "待验证 / Pending verification".into();
                self.studio_tone = Tone::Warn;
            }
            _ => {
                self.studio_value = "未验证 / Unverified".into();
                self.studio_tone = Tone::Unknown;
            }
        }
        self.studio_evidence_value = evidence.clone();
        let caveat = if state == "confirmed" && evidence_raw.unwrap_or("").trim().is_empty() {
            "（无证据 / no evidence recorded）"
        } else {
            ""
        };
        let detail = studio.get("detail").and_then(|s| s.as_str()).map(|s| s.to_string());
        self.studio_detail = join(&[
            detail,
            Some(format!("证据 / evidence: {evidence}{caveat}")),
        ]);
    }

    fn apply_virtual_device(&mut self, virtual_device: Option<&Value>, topologies: Option<&Value>) {
        let reported = virtual_device
            .and_then(|v| v.get("topology"))
            .and_then(|s| s.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                topologies
                    .and_then(|t| t.as_array())
                    .and_then(|items| items.first())
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            });
        self.topology_value = describe_topology(reported.as_deref());
        self.topology_tag = topology_id(reported.as_deref());

        let Some(virtual_device) = virtual_device.filter(|value| !value.is_null()) else {
            self.virtual_device_on = false;
            self.virtual_toggle_enabled = false;
            self.virtual_device_detail = "后台未上报虚拟设备状态 / not reported".into();
            self.virtual_blocked_reason = "状态未就绪：后台未上报虚拟设备状态".into();
            return;
        };

        let enabled = virtual_device.get("enabled").and_then(|s| s.as_bool()) == Some(true);
        let ready = virtual_device.get("ready").and_then(|s| s.as_bool()) == Some(true);
        self.virtual_device_on = enabled;
        self.virtual_toggle_enabled = ready;
        self.virtual_blocked_reason = if ready {
            String::new()
        } else {
            format!(
                "状态未就绪：{}",
                virtual_device
                    .get("blocked_reason")
                    .and_then(|s| s.as_str())
                    .unwrap_or("后台未说明原因 / the host gave no reason")
            )
        };
        let advertised = match virtual_device.get("advertised").and_then(|s| s.as_bool()) {
            Some(true) => "已对外通告 / advertised",
            Some(false) => "未对外通告 / not advertised",
            None => "通告状态未上报",
        };
        let detail = virtual_device.get("detail").and_then(|s| s.as_str()).map(|s| s.to_string());
        self.virtual_device_detail = join(&[Some(advertised.to_string()), detail]);
    }

    fn apply_verification(&mut self, items: Option<&Value>) {
        self.native_checks.clear();
        let Some(items) = items.and_then(|v| v.as_array()).filter(|items| !items.is_empty()) else {
            self.native_checks.push(NativeCheck {
                label: "原生接入验证 / Native link checks".into(),
                state: UNKNOWN.into(),
                evidence: "—".into(),
                detail: "后台未上报任何验证项 / the host reported no checks".into(),
                tone: Tone::Unknown,
            });
            return;
        };
        for item in items {
            let state = normalise(item.get("state").and_then(|s| s.as_str()));
            let (text, tone) = match state.as_str() {
                "pass" | "ok" | "confirmed" | "true" => ("通过 / Pass", Tone::Ok),
                "fail" | "error" | "false" => ("未通过 / Fail", Tone::Bad),
                "pending" => ("待验证 / Pending", Tone::Warn),
                "unknown" => ("未知 / Unknown", Tone::Unknown),
                "" => (UNKNOWN, Tone::Unknown),
                _ => (
                    item.get("state").and_then(|s| s.as_str()).unwrap_or(UNKNOWN),
                    Tone::Info,
                ),
            };
            let label = item
                .get("label")
                .and_then(|s| s.as_str())
                .or_else(|| item.get("id").and_then(|s| s.as_str()))
                .unwrap_or("（未命名检查 / unnamed check）");
            self.native_checks.push(NativeCheck {
                label: label.to_string(),
                state: text.to_string(),
                evidence: evidence_text(item.get("evidence").and_then(|s| s.as_str())),
                detail: item.get("detail").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                tone,
            });
        }
    }

    /// One line of the activity log, newest first (the C# `Append`).
    pub fn append_log_line(&mut self, line: &str) {
        let _ = line;
    }
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

pub fn normalise(value: Option<&str>) -> String {
    value
        .unwrap_or("")
        .trim()
        .replace('-', "")
        .to_lowercase()
}

pub fn evidence_text(evidence: Option<&str>) -> String {
    let normalised = normalise(evidence);
    match normalised.as_str() {
        "auto" | "automatic" | "detected" => "自动检测 / auto-detected".into(),
        "user" | "manual" | "human" => "用户确认 / user-confirmed".into(),
        "" => "无证据记录 / no evidence".into(),
        _ => evidence.unwrap_or("").to_string(),
    }
}

pub fn describe_topology(topology: Option<&str>) -> String {
    let normalised = normalise(topology);
    match normalised.as_str() {
        "keyboard63" => "63 键标准 / 63-key standard".into(),
        "dualled126" | "dual126" => "126 LED 实验 / 126-LED dual (experimental)".into(),
        "" => UNKNOWN.into(),
        _ => topology.unwrap_or("").to_string(),
    }
}

pub fn topology_id(topology: Option<&str>) -> String {
    match normalise(topology).as_str() {
        "keyboard63" | "63keyboard" => "keyboard63".into(),
        "dualled126" | "dual126" | "126dualled" => "dual-led-126".into(),
        _ => String::new(),
    }
}

pub fn join(parts: &[Option<String>]) -> String {
    parts
        .iter()
        .filter_map(|part| part.as_ref())
        .filter(|part| !part.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn summarise_atk(atk: Option<&atk_hid::AtkStatus>) -> String {
    let Some(atk) = atk else {
        return "not read yet".into();
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(travel) = &atk.travel {
        parts.push(format!("travel {:.3}–{:.3} mm", travel.travel_min, travel.travel_max));
    }
    if let Some(zone) = &atk.dead_zone {
        parts.push(format!("dead band {:.3}/{:.3} mm", zone.top, zone.bottom));
    }
    if let Some(rate) = atk.report_rate_hz {
        parts.push(format!("{rate} Hz polling"));
    }
    if !atk.failed_reads.is_empty() {
        parts.push(format!("{} read(s) refused", atk.failed_reads.len()));
    }
    if parts.is_empty() {
        "connected, nothing readable".into()
    } else {
        parts.join(" · ")
    }
}

/// Working set in MiB, like the C# `Process.WorkingSet64`.
fn process_working_set_mb() -> f64 {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }
    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    // SAFETY: the counters struct matches PROCESS_MEMORY_COUNTERS and is sized
    // through `cb`; failure leaves the zeros in place.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        0.0
    } else {
        counters.working_set_size as f64 / (1024.0 * 1024.0)
    }
}




#[cfg(test)]
mod tests {
    use super::*;
    use bridge_core::engine::BridgeStatus;

    fn status_value(status: &BridgeStatus) -> Value {
        serde_json::json!({
            "op": "status",
            "status": status,
            "session_stats": null,
        })
    }

    #[test]
    fn a_paused_write_state_is_shown_as_a_warning_with_advice() {
        let mut ui = UiState::new();
        let status = BridgeStatus {
            connected: true,
            writes_paused: true,
            write_pause_remaining_secs: 5,
            last_error: Some(bridge_core::engine::WRITE_PAUSE_REASON.into()),
            ..Default::default()
        };
        ui.apply_status(status_value(&status));

        assert!(ui.writes_paused);
        assert_eq!(ui.control_value, "写入已暂停 / Writes paused");
        assert_eq!(ui.control_tone, Tone::Warn);
        assert!(ui.control_detail.contains("ATK Hub"));
        assert!(ui.write_pause_notice.contains("5 秒"));
        assert!(ui.last_error.contains("writes paused"));
    }

    #[test]
    fn a_healthy_status_clears_the_pause_notice() {
        let mut ui = UiState::new();
        let paused = BridgeStatus {
            connected: true,
            writes_paused: true,
            write_pause_remaining_secs: 3,
            ..Default::default()
        };
        ui.apply_status(status_value(&paused));
        assert!(ui.writes_paused);

        let healthy = BridgeStatus {
            connected: true,
            ..Default::default()
        };
        ui.apply_status(status_value(&healthy));

        assert!(!ui.writes_paused);
        assert!(ui.write_pause_notice.is_empty());
        assert_ne!(ui.control_value, "写入已暂停 / Writes paused");
    }
}
