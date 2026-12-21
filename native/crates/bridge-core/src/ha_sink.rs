//! Asynchronous Home Assistant (Mi Home / Xiaomi) color-light sink over WebSocket.
//!
//! Pure `std::net::TcpStream` implementation (RFC 6455 client for `http://` / `ws://`
//! local-network Home Assistant instances) so the workspace stays `--offline` with
//! zero new crates.
//!
//! Only `light.*` entities (and light groups) whose `supported_color_modes` includes
//! a true color mode (`rgb`, `rgbw`, `rgbww`, `hs`, `xy`) are accepted. Non-color
//! lights (`onoff`, `brightness`, `color_temp`) are rejected both during discovery
//! and before sending commands.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const COLOR_MODES: [&str; 5] = ["rgb", "rgbw", "rgbww", "hs", "xy"];

fn default_ha_url() -> String {
    "http://homeassistant.local:8123".into()
}
fn default_min_interval_ms() -> u64 {
    200
}
fn default_delta_threshold() -> u8 {
    6
}
fn default_zone() -> String {
    "avg".into()
}
fn default_one() -> f32 {
    1.0
}

/// Persisted Home Assistant Mi Home lighting configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HaConfig {
    pub enabled: bool,
    #[serde(default = "default_ha_url")]
    pub url: String,
    pub token: String,
    pub entities: Vec<String>,
    /// Minimum interval between pushes in milliseconds (40..=2000).
    /// Suggested: 50 ms Yeelight LAN, 200 ms Wi-Fi MIoT, 500 ms Mesh/Zigbee/Cloud.
    #[serde(default = "default_min_interval_ms")]
    pub min_interval_ms: u64,
    /// Ignore frames whose max per-channel delta is below this threshold (0..=50).
    #[serde(default = "default_delta_threshold")]
    pub delta_threshold: u8,
    /// Send `light.turn_off` instead of keeping minimum brightness when RGB is `[0, 0, 0]`.
    pub turn_off_on_black: bool,
    /// Dynamically send Home Assistant `brightness` (1..=255) based on Razer color peak brightness.
    /// When enabled, `rgb_color` is normalized to peak 255 to preserve hue/saturation while
    /// `brightness` tracks the actual intensity.
    #[serde(default)]
    pub auto_brightness: bool,
    /// Which region of the 63-key frame to sample: `"avg"`, `"left"`, `"center"`, `"right"`.
    #[serde(default = "default_zone")]
    pub zone: String,
    /// Independent brightness multiplier for HA lights (0.0..=2.0).
    #[serde(default = "default_one")]
    pub brightness: f32,
    /// Independent saturation multiplier for HA lights (0.0..=4.0).
    #[serde(default = "default_one")]
    pub saturation: f32,
    /// Independent post-sRGB output gain for HA lights (0.0..=6.0).
    #[serde(default = "default_one")]
    pub output_gain: f32,
    /// Independent black floor cutoff for HA lights (0..=60).
    pub black_floor: u8,
    /// Independent low-chroma denoise for HA lights (0..=20).
    pub denoise: u8,
}

impl Default for HaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: default_ha_url(),
            token: String::new(),
            entities: Vec::new(),
            min_interval_ms: default_min_interval_ms(),
            delta_threshold: default_delta_threshold(),
            turn_off_on_black: false,
            auto_brightness: false,
            zone: default_zone(),
            brightness: 1.0,
            saturation: 1.0,
            output_gain: 1.0,
            black_floor: 0,
            denoise: 0,
        }
    }
}

impl HaConfig {
    pub fn clamped(mut self) -> Self {
        self.min_interval_ms = self.min_interval_ms.clamp(40, 2000);
        self.delta_threshold = self.delta_threshold.min(50);
        self.brightness = self.brightness.clamp(0.0, 2.0);
        self.saturation = self.saturation.clamp(0.0, 4.0);
        self.output_gain = self.output_gain.clamp(0.0, 6.0);
        self.black_floor = self.black_floor.min(60);
        self.denoise = self.denoise.min(20);
        if !matches!(self.zone.as_str(), "avg" | "left" | "center" | "right") {
            self.zone = default_zone();
        }
        self.entities.retain(|id| id.starts_with("light."));
        self
    }
}

/// Split an RGB color into `(normalized_rgb, brightness_1_to_255)` for Home Assistant
/// `light.turn_on`. Pure black returns `([0, 0, 0], 0)`.
pub fn compute_auto_brightness_color(rgb: [u8; 3]) -> ([u8; 3], u8) {
    let peak = rgb[0].max(rgb[1]).max(rgb[2]);
    if peak == 0 {
        return ([0, 0, 0], 0);
    }
    let norm = |c: u8| -> u8 { ((c as u16 * 255 + (peak as u16 / 2)) / peak as u16).min(255) as u8 };
    ([norm(rgb[0]), norm(rgb[1]), norm(rgb[2])], peak)
}

/// Build the Home Assistant `call_service` payload for pushing a processed RGB color.
/// Returns `(payload, sent_rgb, optional_brightness)`.
pub fn build_color_push_payload(id: u64, cfg: &HaConfig, rgb: [u8; 3]) -> (Value, [u8; 3], Option<u8>) {
    if rgb == [0, 0, 0] && cfg.turn_off_on_black {
        let payload = json!({
            "id": id,
            "type": "call_service",
            "domain": "light",
            "service": "turn_off",
            "service_data": {
                "entity_id": cfg.entities,
                "transition": 0
            }
        });
        return (payload, [0, 0, 0], Some(0));
    }
    if cfg.auto_brightness {
        let (norm_rgb, peak) = compute_auto_brightness_color(rgb);
        let bri = peak.max(1);
        let payload = json!({
            "id": id,
            "type": "call_service",
            "domain": "light",
            "service": "turn_on",
            "service_data": {
                "entity_id": cfg.entities,
                "rgb_color": [norm_rgb[0], norm_rgb[1], norm_rgb[2]],
                "brightness": bri,
                "transition": 0
            }
        });
        (payload, norm_rgb, Some(bri))
    } else {
        let payload = json!({
            "id": id,
            "type": "call_service",
            "domain": "light",
            "service": "turn_on",
            "service_data": {
                "entity_id": cfg.entities,
                "rgb_color": [rgb[0], rgb[1], rgb[2]],
                "transition": 0
            }
        });
        (payload, rgb, None)
    }
}

/// Apply HA-specific black floor, denoise, saturation, brightness, and output gain.
pub fn apply_ha_color(rgb: [u8; 3], cfg: &HaConfig) -> [u8; 3] {
    let mut pr = rgb[0];
    let mut pg = rgb[1];
    let mut pb = rgb[2];
    let hi = pr.max(pg).max(pb);
    let lo = pr.min(pg).min(pb);
    let floor = cfg.black_floor.min(60);
    if floor > 0 {
        if hi <= floor {
            return [0, 0, 0];
        }
        let span = (255 - floor) as f32;
        let remap = |c: u8| -> u8 {
            ((c.saturating_sub(floor) as f32) * 255.0 / span)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        pr = remap(pr);
        pg = remap(pg);
        pb = remap(pb);
    }
    if cfg.denoise > 0 && hi > 0 && hi.saturating_sub(lo) <= cfg.denoise {
        let g = ((pr as u16 + pg as u16 + pb as u16) / 3) as u8;
        pr = g;
        pg = g;
        pb = g;
    }
    let mut r = pr as f32;
    let mut g = pg as f32;
    let mut b = pb as f32;
    if (cfg.saturation - 1.0).abs() > f32::EPSILON {
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        r = luma + (r - luma) * cfg.saturation;
        g = luma + (g - luma) * cfg.saturation;
        b = luma + (b - luma) * cfg.saturation;
    }
    let scale = cfg.brightness * cfg.output_gain;
    [
        (r * scale).round().clamp(0.0, 255.0) as u8,
        (g * scale).round().clamp(0.0, 255.0) as u8,
        (b * scale).round().clamp(0.0, 255.0) as u8,
    ]
}

/// One color-capable Home Assistant light or light group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HaLightEntity {
    pub entity_id: String,
    pub friendly_name: String,
    pub is_group: bool,
    pub member_count: usize,
    pub color_modes: Vec<String>,
    /// Area / room name from Home Assistant area/device/entity registry.
    #[serde(default)]
    pub area: String,
    /// Integration / source platform (e.g. `xiaomi_home`, `xiaomi_miot`, `yeelight`, `group`).
    #[serde(default)]
    pub source: String,
}

/// Live telemetry for the Home Assistant sink.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HaStatus {
    pub enabled: bool,
    pub connected: bool,
    pub sent: u64,
    pub skipped: u64,
    pub errors: u64,
    pub last_rgb: Option<[u8; 3]>,
    pub detail: String,
}

/// Return `Some(HaLightEntity)` only if `state` is a `light.*` entity whose
/// `attributes.supported_color_modes` includes at least one color mode.
pub fn filter_color_light(state: &Value) -> Option<HaLightEntity> {
    let entity_id = state.get("entity_id")?.as_str()?;
    if !entity_id.starts_with("light.") {
        return None;
    }
    let attrs = state.get("attributes")?.as_object()?;
    let modes_val = attrs.get("supported_color_modes")?.as_array()?;
    let color_modes: Vec<String> = modes_val
        .iter()
        .filter_map(|v| v.as_str())
        .filter(|m| COLOR_MODES.contains(m))
        .map(|s| s.to_string())
        .collect();
    if color_modes.is_empty() {
        return None;
    }
    let members = attrs
        .get("entity_id")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let friendly_name = attrs
        .get("friendly_name")
        .and_then(|v| v.as_str())
        .unwrap_or(entity_id)
        .to_string();
    Some(HaLightEntity {
        entity_id: entity_id.to_string(),
        friendly_name,
        is_group: members > 0,
        member_count: members,
        color_modes,
        area: String::new(),
        source: String::new(),
    })
}

/// Sample one RGB triple from a 63-key frame according to `zone`.
pub fn sample_zone_rgb(keys: &[[u8; 3]], zone: &str) -> [u8; 3] {
    if keys.is_empty() {
        return [0, 0, 0];
    }
    let mut r_sum = 0u32;
    let mut g_sum = 0u32;
    let mut b_sum = 0u32;
    let mut count = 0u32;
    for (idx, rgb) in keys.iter().enumerate() {
        let include = match zone {
            "left" => idx % 14 < 5,
            "center" => (5..9).contains(&(idx % 14)),
            "right" => idx % 14 >= 9,
            _ => true,
        };
        if include {
            r_sum += rgb[0] as u32;
            g_sum += rgb[1] as u32;
            b_sum += rgb[2] as u32;
            count += 1;
        }
    }
    if count == 0 {
        return keys[0];
    }
    [
        (r_sum / count) as u8,
        (g_sum / count) as u8,
        (b_sum / count) as u8,
    ]
}

fn should_send(last: Option<[u8; 3]>, next: [u8; 3], threshold: u8) -> bool {
    let Some(prev) = last else {
        return true;
    };
    let dr = (prev[0] as i16 - next[0] as i16).unsigned_abs() as u8;
    let dg = (prev[1] as i16 - next[1] as i16).unsigned_abs() as u8;
    let db = (prev[2] as i16 - next[2] as i16).unsigned_abs() as u8;
    let max_delta = dr.max(dg).max(db);
    // Always push pure black transitions immediately if not already black.
    if (next == [0, 0, 0] && prev != [0, 0, 0]) || (next != [0, 0, 0] && prev == [0, 0, 0]) {
        return true;
    }
    max_delta >= threshold
}

/// Parse `http://host[:port]` or `ws://host[:port]` into `(host, port, path)`.
pub fn parse_ha_ws_url(raw: &str) -> Result<(String, u16, String), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("ws://") {
        r
    } else if trimmed.starts_with("https://") || trimmed.starts_with("wss://") {
        return Err("当前内置客户端仅支持局域网 http:// / ws:// 地址，请改用本地内网地址".into());
    } else {
        trimmed
    };
    let (host_port, base_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if host_port.is_empty() {
        return Err("Home Assistant 地址不能为空".into());
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p
                .parse()
                .map_err(|_| format!("无效端口号: {p}"))?;
            (h.to_string(), port)
        }
        None => (host_port.to_string(), 8123),
    };
    let ws_path = if base_path.ends_with("/api/websocket") {
        base_path.to_string()
    } else {
        format!("{base_path}/api/websocket")
    };
    Ok((host, port, ws_path))
}

struct WsClient {
    stream: TcpStream,
}

impl WsClient {
    fn connect(raw_url: &str) -> Result<Self, String> {
        let (host, port, path) = parse_ha_ws_url(raw_url)?;
        let addr = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| format!("解析地址 {host}:{port} 失败: {e}"))?
            .next()
            .ok_or_else(|| format!("找不到地址 {host}:{port}"))?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
            .map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_nodelay(true);

        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("发送 WebSocket 握手失败: {e}"))?;

        let mut header = Vec::with_capacity(512);
        let mut buf = [0u8; 1];
        while !header.ends_with(b"\r\n\r\n") && header.len() < 4096 {
            let n = stream
                .read(&mut buf)
                .map_err(|e| format!("读取握手响应失败: {e}"))?;
            if n == 0 {
                return Err("Home Assistant 关闭了握手连接".into());
            }
            header.push(buf[0]);
        }
        let header_str = String::from_utf8_lossy(&header);
        if !header_str.starts_with("HTTP/1.1 101") && !header_str.starts_with("HTTP/1.0 101") {
            let first = header_str.lines().next().unwrap_or("unknown");
            return Err(format!("WebSocket 升级失败: {first}"));
        }
        Ok(Self { stream })
    }

    fn send_json(&mut self, value: &Value) -> Result<(), String> {
        let payload = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x81); // FIN + text frame
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let len = payload.len();
        if len <= 125 {
            frame.push(0x80 | len as u8);
        } else if len <= 65535 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("发送 WebSocket 帧失败: {e}"))
    }

    fn recv_json(&mut self) -> Result<Value, String> {
        loop {
            let mut h2 = [0u8; 2];
            self.stream
                .read_exact(&mut h2)
                .map_err(|e| format!("读取 WebSocket 帧头失败: {e}"))?;
            let opcode = h2[0] & 0x0f;
            let masked = (h2[1] & 0x80) != 0;
            let mut len = (h2[1] & 0x7f) as u64;
            if len == 126 {
                let mut ext = [0u8; 2];
                self.stream
                    .read_exact(&mut ext)
                    .map_err(|e| format!("读取帧长度失败: {e}"))?;
                len = u16::from_be_bytes(ext) as u64;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                self.stream
                    .read_exact(&mut ext)
                    .map_err(|e| format!("读取帧长度失败: {e}"))?;
                len = u64::from_be_bytes(ext);
            }
            if len > 4 * 1024 * 1024 {
                return Err("WebSocket 响应过大".into());
            }
            let mut mask = [0u8; 4];
            if masked {
                self.stream
                    .read_exact(&mut mask)
                    .map_err(|e| format!("读取掩码失败: {e}"))?;
            }
            let mut payload = vec![0u8; len as usize];
            if len > 0 {
                self.stream
                    .read_exact(&mut payload)
                    .map_err(|e| format!("读取帧内容失败: {e}"))?;
            }
            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }
            match opcode {
                0x8 => return Err("Home Assistant 主动断开了连接".into()),
                0x9 => {
                    // Ping -> send empty Pong
                    let _ = self.stream.write_all(&[0x8a, 0x80, 0, 0, 0, 0]);
                }
                0x1 => {
                    return serde_json::from_slice(&payload)
                        .map_err(|e| format!("解析 Home Assistant JSON 失败: {e}"));
                }
                _ => {}
            }
        }
    }

    fn auth(&mut self, token: &str) -> Result<(), String> {
        let first = self.recv_json()?;
        if first.get("type").and_then(|v| v.as_str()) != Some("auth_required") {
            return Err("未收到 Home Assistant auth_required 消息".into());
        }
        self.send_json(&json!({
            "type": "auth",
            "access_token": token.trim(),
        }))?;
        let resp = self.recv_json()?;
        match resp.get("type").and_then(|v| v.as_str()) {
            Some("auth_ok") => Ok(()),
            Some("auth_invalid") => Err("Home Assistant 长期访问令牌无效".into()),
            other => Err(format!("未知认证响应: {other:?}")),
        }
    }
}

fn ws_call(ws: &mut WsClient, id: u64, msg_type: &str) -> Option<Value> {
    ws.send_json(&json!({ "id": id, "type": msg_type })).ok()?;
    for _ in 0..128 {
        let msg = ws.recv_json().ok()?;
        if msg.get("id").and_then(|v| v.as_u64()) == Some(id) {
            if msg.get("success").and_then(|v| v.as_bool()) == Some(true) {
                return msg.get("result").cloned();
            }
            return None;
        }
    }
    None
}

/// Snapshot of a light's state right before ATK Bridge starts controlling it.
#[derive(Debug, Clone, PartialEq)]
struct SavedLightState {
    entity_id: String,
    was_on: bool,
    brightness: Option<u8>,
    color_mode: Option<String>,
    rgb_color: Option<[u8; 3]>,
    hs_color: Option<[f64; 2]>,
    xy_color: Option<[f64; 2]>,
    color_temp_kelvin: Option<u32>,
}

fn parse_saved_light_state(state: &Value) -> Option<SavedLightState> {
    let entity_id = state.get("entity_id")?.as_str()?;
    if !entity_id.starts_with("light.") {
        return None;
    }
    let was_on = state.get("state").and_then(|v| v.as_str()) == Some("on");
    let attrs = state.get("attributes");
    let brightness = attrs
        .and_then(|a| a.get("brightness"))
        .and_then(|v| v.as_u64())
        .map(|b| b.min(255) as u8);
    let color_mode = attrs
        .and_then(|a| a.get("color_mode"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let rgb_color = attrs
        .and_then(|a| a.get("rgb_color"))
        .and_then(|v| v.as_array())
        .filter(|arr| arr.len() == 3)
        .and_then(|arr| {
            Some([
                arr[0].as_u64()?.min(255) as u8,
                arr[1].as_u64()?.min(255) as u8,
                arr[2].as_u64()?.min(255) as u8,
            ])
        });
    let hs_color = attrs
        .and_then(|a| a.get("hs_color"))
        .and_then(|v| v.as_array())
        .filter(|arr| arr.len() == 2)
        .and_then(|arr| Some([arr[0].as_f64()?, arr[1].as_f64()?]));
    let xy_color = attrs
        .and_then(|a| a.get("xy_color"))
        .and_then(|v| v.as_array())
        .filter(|arr| arr.len() == 2)
        .and_then(|arr| Some([arr[0].as_f64()?, arr[1].as_f64()?]));
    let color_temp_kelvin = attrs
        .and_then(|a| a.get("color_temp_kelvin"))
        .and_then(|v| v.as_u64())
        .map(|k| k as u32);
    Some(SavedLightState {
        entity_id: entity_id.to_string(),
        was_on,
        brightness,
        color_mode,
        rgb_color,
        hs_color,
        xy_color,
        color_temp_kelvin,
    })
}

fn build_restore_payload(id: u64, saved: &SavedLightState) -> Value {
    if !saved.was_on {
        return json!({
            "id": id,
            "type": "call_service",
            "domain": "light",
            "service": "turn_off",
            "service_data": {
                "entity_id": saved.entity_id,
                "transition": 0
            }
        });
    }
    let mut data = serde_json::Map::new();
    data.insert("entity_id".into(), json!(saved.entity_id));
    data.insert("transition".into(), json!(0));
    if let Some(b) = saved.brightness {
        data.insert("brightness".into(), json!(b));
    }
    let mode = saved.color_mode.as_deref().unwrap_or("");
    let inserted_color = match mode {
        "color_temp" => saved.color_temp_kelvin.map(|k| {
            data.insert("color_temp_kelvin".into(), json!(k));
        }),
        "hs" => saved.hs_color.map(|hs| {
            data.insert("hs_color".into(), json!(hs));
        }),
        "xy" => saved.xy_color.map(|xy| {
            data.insert("xy_color".into(), json!(xy));
        }),
        _ => saved.rgb_color.map(|rgb| {
            data.insert("rgb_color".into(), json!(rgb));
        }),
    };
    if inserted_color.is_none() {
        if let Some(rgb) = saved.rgb_color {
            data.insert("rgb_color".into(), json!(rgb));
        } else if let Some(hs) = saved.hs_color {
            data.insert("hs_color".into(), json!(hs));
        } else if let Some(xy) = saved.xy_color {
            data.insert("xy_color".into(), json!(xy));
        } else if let Some(k) = saved.color_temp_kelvin {
            data.insert("color_temp_kelvin".into(), json!(k));
        }
    }
    json!({
        "id": id,
        "type": "call_service",
        "domain": "light",
        "service": "turn_on",
        "service_data": Value::Object(data)
    })
}

fn restore_entities(
    ws: &mut WsClient,
    next_id: &mut u64,
    saved_states: &mut HashMap<String, SavedLightState>,
    entities: &[String],
) -> usize {
    let mut restored = 0usize;
    for eid in entities {
        if let Some(saved) = saved_states.remove(eid) {
            *next_id += 1;
            let payload = build_restore_payload(*next_id, &saved);
            if ws.send_json(&payload).is_ok() {
                restored += 1;
            }
        }
    }
    restored
}

fn snapshot_new_entities(
    ws: &mut WsClient,
    next_id: &mut u64,
    saved_states: &mut HashMap<String, SavedLightState>,
    entities: &[String],
) {
    let missing: Vec<&String> = entities
        .iter()
        .filter(|id| !saved_states.contains_key(*id))
        .collect();
    if missing.is_empty() {
        return;
    }
    *next_id += 1;
    let Some(result) = ws_call(ws, *next_id, "get_states") else {
        return;
    };
    let Some(arr) = result.as_array() else {
        return;
    };
    for state in arr {
        if let Some(saved) = parse_saved_light_state(state) {
            if missing.iter().any(|m| m.as_str() == saved.entity_id) {
                saved_states.insert(saved.entity_id.clone(), saved);
            }
        }
    }
}

fn enrich_lights_metadata(
    lights: &mut [HaLightEntity],
    areas: Option<&Value>,
    devices: Option<&Value>,
    entities: Option<&Value>,
) {
    use std::collections::HashMap;
    let mut area_names: HashMap<String, String> = HashMap::new();
    if let Some(arr) = areas.and_then(|v| v.as_array()) {
        for a in arr {
            if let (Some(id), Some(name)) = (
                a.get("area_id").and_then(|v| v.as_str()),
                a.get("name").and_then(|v| v.as_str()),
            ) {
                area_names.insert(id.to_string(), name.to_string());
            }
        }
    }
    let mut device_area: HashMap<String, String> = HashMap::new();
    if let Some(arr) = devices.and_then(|v| v.as_array()) {
        for d in arr {
            if let (Some(id), Some(area_id)) = (
                d.get("id").and_then(|v| v.as_str()),
                d.get("area_id").and_then(|v| v.as_str()),
            ) {
                if !area_id.is_empty() {
                    device_area.insert(id.to_string(), area_id.to_string());
                }
            }
        }
    }
    let mut entity_meta: HashMap<String, (Option<String>, Option<String>, Option<String>)> =
        HashMap::new();
    if let Some(arr) = entities.and_then(|v| v.as_array()) {
        for e in arr {
            if let Some(eid) = e.get("entity_id").and_then(|v| v.as_str()) {
                let area_id = e
                    .get("area_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let device_id = e
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let platform = e
                    .get("platform")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                entity_meta.insert(eid.to_string(), (area_id, device_id, platform));
            }
        }
    }
    for light in lights.iter_mut() {
        if let Some((e_area, dev_id, platform)) = entity_meta.get(&light.entity_id) {
            let resolved_area_id = e_area
                .as_ref()
                .or_else(|| dev_id.as_ref().and_then(|d| device_area.get(d)));
            light.area = resolved_area_id
                .and_then(|aid| area_names.get(aid))
                .cloned()
                .unwrap_or_else(|| "未分配房间".into());
            light.source = platform
                .clone()
                .unwrap_or_else(|| if light.is_group { "group".into() } else { "未知来源".into() });
        } else {
            light.area = "未分配房间".into();
            light.source = if light.is_group {
                "group".into()
            } else {
                "未知来源".into()
            };
        }
    }
}

/// Discover only color-capable `light.*` entities and light groups from Home Assistant.
pub fn fetch_color_lights(url: &str, token: &str) -> Result<Vec<HaLightEntity>, String> {
    if token.trim().is_empty() {
        return Err("请先填写 Home Assistant 长期访问令牌 (Long-Lived Access Token)".into());
    }
    let mut ws = WsClient::connect(url)?;
    ws.auth(token)?;
    ws.send_json(&json!({ "id": 1, "type": "get_states" }))?;
    loop {
        let msg = ws.recv_json()?;
        if msg.get("id").and_then(|v| v.as_u64()) != Some(1) {
            continue;
        }
        if msg.get("success").and_then(|v| v.as_bool()) != Some(true) {
            return Err("get_states 调用失败".into());
        }
        let arr = msg
            .get("result")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "get_states 未返回数组".to_string())?;
        let mut lights: Vec<HaLightEntity> = arr.iter().filter_map(filter_color_light).collect();
        // Best-effort registry queries for room (area) and integration (source).
        let areas = ws_call(&mut ws, 2, "config/area_registry/list");
        let devices = ws_call(&mut ws, 3, "config/device_registry/list");
        let entities = ws_call(&mut ws, 4, "config/entity_registry/list");
        enrich_lights_metadata(&mut lights, areas.as_ref(), devices.as_ref(), entities.as_ref());
        // Light groups first, then room, then friendly name.
        lights.sort_by(|a, b| {
            b.is_group
                .cmp(&a.is_group)
                .then_with(|| a.area.cmp(&b.area))
                .then_with(|| a.friendly_name.cmp(&b.friendly_name))
        });
        return Ok(lights);
    }
}

struct HaShared {
    config: HaConfig,
    latest_rgb: Option<[u8; 3]>,
    status: HaStatus,
    stop: bool,
}

/// Handle to the non-blocking background Home Assistant push worker.
pub struct HaSink {
    shared: Arc<Mutex<HaShared>>,
}

impl HaSink {
    pub fn new(config: HaConfig) -> Self {
        let config = config.clamped();
        let status = HaStatus {
            enabled: config.enabled,
            detail: if config.enabled {
                "等待连接 Home Assistant".into()
            } else {
                "已禁用".into()
            },
            ..Default::default()
        };
        let shared = Arc::new(Mutex::new(HaShared {
            config,
            latest_rgb: None,
            status,
            stop: false,
        }));
        let worker_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("ha-sink".into())
            .spawn(move || worker_loop(worker_shared))
            .ok();
        Self { shared }
    }

    pub fn update_config(&self, config: HaConfig) {
        let mut guard = self.shared.lock();
        guard.config = config.clamped();
        guard.status.enabled = guard.config.enabled;
        if !guard.config.enabled {
            guard.status.connected = false;
            guard.status.detail = "已禁用".into();
        }
    }

    /// Overwrite the latest RGB frame (non-blocking, never stalls the keyboard loop).
    pub fn submit_rgb(&self, rgb: [u8; 3]) {
        let mut guard = self.shared.lock();
        if guard.config.enabled {
            guard.latest_rgb = Some(rgb);
        }
    }

    pub fn status(&self) -> HaStatus {
        self.shared.lock().status.clone()
    }
}

impl Drop for HaSink {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
    }
}

fn worker_loop(shared: Arc<Mutex<HaShared>>) {
    let mut ws: Option<WsClient> = None;
    let mut connected_key: Option<(String, String)> = None;
    let mut last_sent_rgb: Option<[u8; 3]> = None;
    let mut last_sent_at = Instant::now() - Duration::from_secs(10);
    let mut next_id = 1u64;
    let mut saved_states: HashMap<String, SavedLightState> = HashMap::new();
    let mut active_entities: Vec<String> = Vec::new();

    loop {
        let (stop, cfg, latest_rgb) = {
            let g = shared.lock();
            (g.stop, g.config.clone(), g.latest_rgb)
        };
        if stop {
            if let Some(client) = ws.as_mut() {
                if !active_entities.is_empty() {
                    let _ = restore_entities(client, &mut next_id, &mut saved_states, &active_entities);
                }
            }
            break;
        }
        if !cfg.enabled || cfg.token.trim().is_empty() || cfg.entities.is_empty() {
            if let Some(client) = ws.as_mut() {
                if !active_entities.is_empty() {
                    let restored =
                        restore_entities(client, &mut next_id, &mut saved_states, &active_entities);
                    active_entities.clear();
                    if restored > 0 {
                        shared.lock().status.detail =
                            format!("已释放并恢复 {restored} 个灯具的接入前状态");
                    }
                }
            }
            ws = None;
            connected_key = None;
            last_sent_rgb = None;
            saved_states.clear();
            active_entities.clear();
            {
                let mut g = shared.lock();
                g.status.connected = false;
                g.status.detail = if !cfg.enabled {
                    if g.status.detail.starts_with("已释放并恢复") {
                        g.status.detail.clone()
                    } else {
                        "已禁用".into()
                    }
                } else if cfg.token.trim().is_empty() {
                    "未填写长期访问令牌".into()
                } else if g.status.detail.starts_with("已释放并恢复") {
                    g.status.detail.clone()
                } else {
                    "未选择任何彩色灯具或灯组".into()
                };
            }
            thread::sleep(Duration::from_millis(250));
            continue;
        }

        let key = (cfg.url.clone(), cfg.token.clone());
        if ws.is_none() || connected_key.as_ref() != Some(&key) {
            if let Some(client) = ws.as_mut() {
                if !active_entities.is_empty() {
                    let _ =
                        restore_entities(client, &mut next_id, &mut saved_states, &active_entities);
                }
            }
            active_entities.clear();
            saved_states.clear();
            ws = None;
            match WsClient::connect(&cfg.url).and_then(|mut c| {
                c.auth(&cfg.token)?;
                Ok(c)
            }) {
                Ok(c) => {
                    ws = Some(c);
                    connected_key = Some(key);
                    last_sent_rgb = None;
                    let mut g = shared.lock();
                    g.status.connected = true;
                    g.status.detail = format!("已连接 · {} 个彩色目标", cfg.entities.len());
                }
                Err(err) => {
                    let mut g = shared.lock();
                    g.status.connected = false;
                    g.status.errors += 1;
                    g.status.detail = err;
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
            }
        }

        // Restore any light that was removed from the active selection.
        let released: Vec<String> = active_entities
            .iter()
            .filter(|id| !cfg.entities.contains(*id))
            .cloned()
            .collect();
        if !released.is_empty() {
            if let Some(client) = ws.as_mut() {
                let restored = restore_entities(client, &mut next_id, &mut saved_states, &released);
                if restored > 0 {
                    shared.lock().status.detail =
                        format!("已放弃并恢复 {restored} 个灯具的接入前状态");
                }
            }
            active_entities.retain(|id| !released.contains(id));
        }

        // Snapshot pre-bridge state for any newly added entities before controlling them.
        let added: Vec<String> = cfg
            .entities
            .iter()
            .filter(|id| !active_entities.contains(*id))
            .cloned()
            .collect();
        if !added.is_empty() {
            if let Some(client) = ws.as_mut() {
                snapshot_new_entities(client, &mut next_id, &mut saved_states, &added);
            }
            active_entities.extend(added);
            last_sent_rgb = None;
        }

        let min_gap = Duration::from_millis(cfg.min_interval_ms);
        if let Some(raw_rgb) = latest_rgb {
            let rgb = apply_ha_color(raw_rgb, &cfg);
            let now = Instant::now();
            if now.saturating_duration_since(last_sent_at) >= min_gap {
                if !should_send(last_sent_rgb, rgb, cfg.delta_threshold) {
                    shared.lock().status.skipped += 1;
                } else if let Some(client) = ws.as_mut() {
                    next_id += 1;
                    let (payload, sent_rgb, opt_bri) = build_color_push_payload(next_id, &cfg, rgb);
                    match client.send_json(&payload) {
                        Ok(()) => {
                            last_sent_rgb = Some(rgb);
                            last_sent_at = now;
                            let mut g = shared.lock();
                            g.status.sent += 1;
                            g.status.last_rgb = Some(rgb);
                            g.status.detail = if let Some(b) = opt_bri {
                                let pct = (b as u16 * 100 + 127) / 255;
                                format!(
                                    "同步中 · RGB({},{},{}) · 亮度 {pct}% · {} 个目标",
                                    sent_rgb[0],
                                    sent_rgb[1],
                                    sent_rgb[2],
                                    cfg.entities.len()
                                )
                            } else {
                                format!(
                                    "同步中 · RGB({},{},{}) · {} 个目标",
                                    sent_rgb[0],
                                    sent_rgb[1],
                                    sent_rgb[2],
                                    cfg.entities.len()
                                )
                            };
                        }
                        Err(err) => {
                            ws = None;
                            connected_key = None;
                            let mut g = shared.lock();
                            g.status.connected = false;
                            g.status.errors += 1;
                            g.status.detail = format!("发送失败，准备重连: {err}");
                            thread::sleep(Duration::from_millis(800));
                            continue;
                        }
                    }
                }
            }
        }

        thread::sleep(Duration::from_millis(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_color_light_accepts_only_color_capable_lights_and_groups() {
        let rgb_bulb = json!({
            "entity_id": "light.desk_rgb",
            "attributes": { "friendly_name": "桌灯", "supported_color_modes": ["rgb", "color_temp"] }
        });
        let group = json!({
            "entity_id": "light.room_group",
            "attributes": {
                "friendly_name": "房间灯组",
                "supported_color_modes": ["xy"],
                "entity_id": ["light.a", "light.b"]
            }
        });
        let ct_only = json!({
            "entity_id": "light.ceiling_ct",
            "attributes": { "friendly_name": "吸顶灯", "supported_color_modes": ["color_temp"] }
        });
        let switch_entity = json!({
            "entity_id": "switch.plug",
            "attributes": { "supported_color_modes": ["rgb"] }
        });

        let parsed = filter_color_light(&rgb_bulb).expect("rgb bulb allowed");
        assert!(!parsed.is_group);
        let parsed_g = filter_color_light(&group).expect("xy group allowed");
        assert!(parsed_g.is_group);
        assert_eq!(parsed_g.member_count, 2);
        assert!(filter_color_light(&ct_only).is_none());
        assert!(filter_color_light(&switch_entity).is_none());
    }

    #[test]
    fn parse_ha_ws_url_handles_http_ws_and_rejects_tls() {
        assert_eq!(
            parse_ha_ws_url("http://192.168.1.10:8123").unwrap(),
            ("192.168.1.10".into(), 8123, "/api/websocket".into())
        );
        assert_eq!(
            parse_ha_ws_url("ws://homeassistant.local:8123/api/websocket").unwrap(),
            ("homeassistant.local".into(), 8123, "/api/websocket".into())
        );
        assert!(parse_ha_ws_url("https://example.com").is_err());
    }

    #[test]
    fn should_send_respects_threshold_and_black_edge() {
        assert!(should_send(None, [10, 20, 30], 6));
        assert!(!should_send(Some([10, 20, 30]), [12, 22, 33], 6));
        assert!(should_send(Some([10, 20, 30]), [17, 20, 30], 6));
        assert!(should_send(Some([2, 2, 2]), [0, 0, 0], 10));
        assert!(should_send(Some([0, 0, 0]), [2, 2, 2], 10));
    }

    #[test]
    fn enrich_lights_metadata_resolves_area_and_source() {
        let mut lights = vec![HaLightEntity {
            entity_id: "light.desk".into(),
            friendly_name: "桌灯".into(),
            is_group: false,
            member_count: 0,
            color_modes: vec!["rgb".into()],
            area: String::new(),
            source: String::new(),
        }];
        let areas = json!([{ "area_id": "study", "name": "书房" }]);
        let devices = json!([{ "id": "dev1", "area_id": "study" }]);
        let entities = json!([{ "entity_id": "light.desk", "device_id": "dev1", "platform": "xiaomi_home" }]);
        enrich_lights_metadata(&mut lights, Some(&areas), Some(&devices), Some(&entities));
        assert_eq!(lights[0].area, "书房");
        assert_eq!(lights[0].source, "xiaomi_home");
    }

    #[test]
    fn saved_light_state_restores_off_rgb_and_color_temp() {
        let off_state = json!({
            "entity_id": "light.bedroom",
            "state": "off",
            "attributes": { "friendly_name": "卧室灯" }
        });
        let saved_off = parse_saved_light_state(&off_state).unwrap();
        let off_payload = build_restore_payload(7, &saved_off);
        assert_eq!(off_payload["service"], "turn_off");
        assert_eq!(off_payload["service_data"]["entity_id"], "light.bedroom");

        let rgb_state = json!({
            "entity_id": "light.desk",
            "state": "on",
            "attributes": {
                "brightness": 180,
                "color_mode": "rgb",
                "rgb_color": [12, 34, 56]
            }
        });
        let saved_rgb = parse_saved_light_state(&rgb_state).unwrap();
        let rgb_payload = build_restore_payload(8, &saved_rgb);
        assert_eq!(rgb_payload["service"], "turn_on");
        assert_eq!(rgb_payload["service_data"]["brightness"], 180);
        assert_eq!(rgb_payload["service_data"]["rgb_color"], json!([12, 34, 56]));

        let ct_state = json!({
            "entity_id": "light.ceiling",
            "state": "on",
            "attributes": {
                "brightness": 220,
                "color_mode": "color_temp",
                "color_temp_kelvin": 4000,
                "rgb_color": [255, 200, 150]
            }
        });
        let saved_ct = parse_saved_light_state(&ct_state).unwrap();
        let ct_payload = build_restore_payload(9, &saved_ct);
        assert_eq!(ct_payload["service"], "turn_on");
        assert_eq!(ct_payload["service_data"]["brightness"], 220);
        assert_eq!(ct_payload["service_data"]["color_temp_kelvin"], 4000);
        assert!(ct_payload["service_data"].get("rgb_color").is_none());
    }

    #[test]
    fn auto_brightness_normalizes_rgb_and_scales_brightness() {
        let mut cfg = HaConfig {
            auto_brightness: true,
            entities: vec!["light.desk".into()],
            ..Default::default()
        };
        let (payload, sent_rgb, bri) = build_color_push_payload(10, &cfg, [100, 50, 0]);
        assert_eq!(sent_rgb, [255, 128, 0]);
        assert_eq!(bri, Some(100));
        assert_eq!(payload["service"], "turn_on");
        assert_eq!(payload["service_data"]["brightness"], 100);
        assert_eq!(payload["service_data"]["rgb_color"], json!([255, 128, 0]));

        // Black with auto_brightness and turn_off_on_black disabled clamps brightness to 1.
        let (dim_payload, _, dim_bri) = build_color_push_payload(11, &cfg, [0, 0, 0]);
        assert_eq!(dim_bri, Some(1));
        assert_eq!(dim_payload["service_data"]["brightness"], 1);

        // Black with turn_off_on_black enabled sends turn_off.
        cfg.turn_off_on_black = true;
        let (off_payload, _, off_bri) = build_color_push_payload(12, &cfg, [0, 0, 0]);
        assert_eq!(off_bri, Some(0));
        assert_eq!(off_payload["service"], "turn_off");

        // Disabled auto_brightness omits brightness field.
        cfg.auto_brightness = false;
        let (raw_payload, raw_rgb, raw_bri) = build_color_push_payload(13, &cfg, [100, 50, 0]);
        assert_eq!(raw_rgb, [100, 50, 0]);
        assert_eq!(raw_bri, None);
        assert!(raw_payload["service_data"].get("brightness").is_none());
    }
}
