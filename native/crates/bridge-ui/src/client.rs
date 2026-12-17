//! The named-pipe client for `atkbridge-host`.
//!
//! One connection per call: the pipe server accepts as many as it likes and a
//! UI that polls from background threads must not make the polls wait on one
//! long-lived connection. Wire format is `bridge_core::ipc` (4-byte length +
//! UTF-8 JSON).

use crate::state::{LogRow, PreviewKey, PreviewView};
use bridge_core::ipc::{self, Request, Response};
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::{Read, Write};

/// One raw request round trip. The error is a message the UI can show as-is.
pub fn call_value(request: &Value) -> Result<Value, String> {
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(ipc::PIPE_NAME)
        .map_err(|error| format!("后台未运行或无法连接（{error}）"))?;

    let body = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    if body.len() > ipc::MAX_MESSAGE {
        return Err("request too large".into());
    }
    let mut bytes = Vec::with_capacity(body.len() + 4);
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&body);

    pipe.write_all(&bytes).map_err(|error| error.to_string())?;
    pipe.flush().map_err(|error| error.to_string())?;

    let mut prefix = [0u8; 4];
    pipe.read_exact(&mut prefix).map_err(|error| error.to_string())?;
    let length = ipc::decode_length(prefix).map_err(|error| error.to_string())?;
    let mut response = vec![0u8; length];
    pipe.read_exact(&mut response).map_err(|error| error.to_string())?;
    serde_json::from_slice::<Value>(&response).map_err(|error| error.to_string())
}

pub fn call(request: &Request) -> Result<Value, String> {
    let value = serde_json::to_value(request).map_err(|error| error.to_string())?;
    call_value(&value)
}

/// Parse a value as the strongly typed response (for the ops bridge-core knows).
pub fn parse(value: Value) -> Result<Response, String> {
    serde_json::from_value(value).map_err(|error| error.to_string())
}

/// `{"op":"<name>"}`
pub fn op(name: &str) -> Value {
    serde_json::json!({ "op": name })
}

pub fn error_message(value: &Value) -> Option<String> {
    if value.get("op").and_then(Value::as_str) == Some("error") {
        Some(
            value
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string(),
        )
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Typed conversions the UI consumes
// ---------------------------------------------------------------------------

pub fn preview_from_value(value: Value) -> Option<PreviewView> {
    let response = parse(value).ok()?;
    let Response::Preview(preview) = response else {
        return None;
    };
    Some(PreviewView {
        seq: preview.seq,
        planes: preview.planes,
        led_count: preview.led_count,
        width_u: preview.width_u,
        simulated: preview.simulated,
        keys: preview
            .keys
            .iter()
            .map(|key| PreviewKey {
                label: key.label.clone(),
                x: key.x,
                y: key.y,
                w: key.w,
                h: key.h,
                led_upper: key.led_upper,
                led_lower: key.led_lower,
            })
            .collect(),
        colors: preview.colors.clone(),
    })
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

pub fn devices_from_value(value: Value) -> Result<Vec<DeviceRow>, String> {
    let response = parse(value)?;
    match response {
        Response::Devices { devices } => Ok(devices
            .into_iter()
            .map(|entry| DeviceRow {
                name: if entry.simulated {
                    format!("{}（模拟）", entry.name)
                } else {
                    entry.name.clone()
                },
                detail: if entry.simulated {
                    format!("{} · 无 USB 流量", entry.model_id)
                } else {
                    format!(
                        "{} · {:x}:{:x} · {}{}",
                        entry.model_id,
                        entry.vendor_id,
                        entry.product_id,
                        entry.product_string.clone().unwrap_or_else(|| "?".into()),
                        if entry.matched_by_hint {
                            " · 按产品字符串匹配"
                        } else {
                            ""
                        }
                    )
                },
                backend: entry.backend,
                model_id: entry.model_id,
                hid_path: entry.hid_path,
                simulated: entry.simulated,
            })
            .collect()),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn logs_from_value(value: Value) -> Result<(Vec<LogRow>, u64), String> {
    let response = parse(value)?;
    match response {
        Response::Logs { entries, next } => Ok((
            entries
                .into_iter()
                .map(|entry| LogRow {
                    seq: entry.seq,
                    time: format!("{:>7.3}s", entry.ts_ms as f64 / 1000.0),
                    level: entry.level.clone(),
                    target: entry.target.clone(),
                    message: entry.message,
                })
                .collect(),
            next,
        )),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn settings_json_from_value(value: Value) -> Result<String, String> {
    let response = parse(value)?;
    match response {
        Response::Settings { json } => Ok(json),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn ok_or_error(value: Value) -> Result<String, String> {
    let response = parse(value)?;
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

pub fn autostart_from_value(value: Value) -> Result<(bool, String), String> {
    let response = parse(value)?;
    match response {
        Response::Autostart { enabled, detail } => Ok((enabled, detail)),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn diagnostics_from_value(value: Value) -> Result<String, String> {
    let response = parse(value)?;
    match response {
        Response::Diagnostics { json } => Ok(json),
        Response::Error { message } => Err(message),
        _ => Err("后台返回了意外的响应".into()),
    }
}

pub fn log_path_from_value(value: Value) -> Result<String, String> {
    let response = parse(value)?;
    match response {
        Response::LogPath { directory, .. } => Ok(directory),
        Response::Error { message } => Err(message),
        _ => Err("后台没有返回日志路径".into()),
    }
}
