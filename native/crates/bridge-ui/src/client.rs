//! The pipe client for `atkbridge-host`.
//!
//! Every call opens its own connection: the pipe server accepts as many as it
//! likes, and a UI that polls in the background must not make the other polls
//! wait on one long-lived connection. The wire format is `bridge_core::ipc`.

use bridge_core::ipc::{self, Request, Response};
use std::fs::OpenOptions;
use std::io::{Read, Write};

/// One request round trip. The error is a message the UI can show as-is.
pub fn call(request: &Request) -> Result<Response, String> {
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(ipc::PIPE_NAME)
        .map_err(|error| format!("后台未运行或无法连接（{error}）"))?;

    let bytes = ipc::encode(request).map_err(|error| error.to_string())?;
    pipe.write_all(&bytes).map_err(|error| error.to_string())?;
    pipe.flush().map_err(|error| error.to_string())?;

    let mut prefix = [0u8; 4];
    pipe.read_exact(&mut prefix).map_err(|error| error.to_string())?;
    let length = ipc::decode_length(prefix).map_err(|error| error.to_string())?;
    let mut body = vec![0u8; length];
    pipe.read_exact(&mut body).map_err(|error| error.to_string())?;
    serde_json::from_slice::<Response>(&body).map_err(|error| error.to_string())
}

/// The slice of `BridgeStatus` the UI renders, copied out so the view layer
/// does not depend on host-only types.
#[derive(Clone, Debug, Default)]
pub struct StatusView {
    pub ok: bool,
    pub running: bool,
    pub simulated: bool,
    pub device_name: String,
    pub device_model: String,
    pub firmware: String,
    pub connected: bool,
    pub source_name: String,
    pub source_available: bool,
    pub fps: f32,
    pub target_hz: u32,
    pub effective_hz: u32,
    pub latency_ms: f32,
    pub frames: u64,
    pub leds_written: u64,
    pub write_ms: f32,
    pub autostart: bool,
    pub last_error: String,
    pub stats: String,
}

impl StatusView {
    pub fn from_response(response: Response) -> Result<StatusView, String> {
        match response {
            Response::Status {
                status,
                session_stats,
            } => {
                let mut view = StatusView {
                    ok: true,
                    running: status.running,
                    simulated: status.simulated,
                    device_name: status.device_name.clone(),
                    device_model: status.device_model.clone(),
                    connected: status.connected,
                    autostart: status.autostart,
                    last_error: status.last_error.clone().unwrap_or_default(),
                    ..Default::default()
                };
                if let Some(session) = &status.session {
                    view.firmware = session
                        .firmware
                        .clone()
                        .unwrap_or_else(|| "固件未读".into());
                } else {
                    view.firmware = "固件未读".into();
                }
                if let Some(source) = &status.source {
                    view.source_name = source.name.clone();
                    view.source_available = source.available;
                }
                if let Some(scheduler) = &status.scheduler {
                    view.target_hz = scheduler.target_hz;
                    view.effective_hz = scheduler.effective_hz;
                }
                view.fps = status.metrics.fps;
                view.latency_ms = status.metrics.latency_p95_ms;
                view.frames = status.metrics.frames;
                view.leds_written = status.metrics.leds_written;
                view.write_ms = status.metrics.write_ms;
                if let Some(stats) = session_stats {
                    view.stats = format!(
                        "写 {} · 读 {} · 查询 {} · 失败 {} · 超时 {} · 拒绝 {} · 限流 {} · 重连 {}",
                        stats.reports_written,
                        stats.reports_read,
                        stats.queries,
                        stats.write_failures,
                        stats.timeouts,
                        stats.denied,
                        stats.rate_limited,
                        stats.reconnects
                    );
                }
                Ok(view)
            }
            Response::Error { message } => Err(message),
            _ => Err("后台返回了意外的响应".into()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DeviceRow {
    pub name: String,
    pub detail: String,
    pub backend: String,
    pub model_id: String,
    pub hid_path: Option<String>,
    pub simulated: bool,
}

pub fn devices_from_response(response: Response) -> Result<Vec<DeviceRow>, String> {
    match response {
        Response::Devices { devices } => Ok(devices
            .into_iter()
            .map(|device| DeviceRow {
                detail: format!(
                    "{} · VID {:04X} PID {:04X} · 用量页 {:04X}:{:02X}{}",
                    device.backend,
                    device.vendor_id,
                    device.product_id,
                    device.usage_page,
                    device.usage,
                    if device.simulated { " · 模拟" } else { "" }
                ),
                name: device.name,
                backend: device.backend,
                model_id: device.model_id,
                hid_path: device.hid_path,
                simulated: device.simulated,
            })
            .collect()),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn logs_from_response(response: Response) -> Result<Vec<String>, String> {
    match response {
        Response::Logs { entries, .. } => Ok(entries
            .iter()
            .rev()
            .take(120)
            .map(|entry| {
                format!(
                    "{:>7.3}s [{:<5}] {}",
                    entry.ts_ms as f64 / 1000.0,
                    entry.level,
                    entry.message
                )
            })
            .rev()
            .collect()),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn diagnostics_from_response(response: Response) -> Result<String, String> {
    match response {
        Response::Diagnostics { json } => Ok(json),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn ok_from_response(response: Response) -> Result<String, String> {
    match response {
        Response::Ok => Ok("完成".into()),
        Response::Autostart { enabled, detail } => Ok(format!(
            "{}：{}",
            if enabled { "已启用" } else { "已停用" },
            detail
        )),
        Response::Error { message } => Err(message),
        _ => Ok("完成".into()),
    }
}

pub fn log_path_from_response(response: Response) -> Result<String, String> {
    match response {
        Response::LogPath { directory, .. } => Ok(directory),
        Response::Error { message } => Err(message),
        _ => Err("后台没有返回日志路径".into()),
    }
}
