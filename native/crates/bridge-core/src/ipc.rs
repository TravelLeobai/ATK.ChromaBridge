//! The wire protocol between the WinUI app and the background host.
//!
//! Framing: a 4-byte little-endian length, then that many bytes of UTF-8 JSON.
//! A frame is one request and one response; there is no multiplexing, because a
//! UI that needs concurrency can open a second pipe.
//!
//! Preview frames are requested, not pushed. That keeps the producer free: if
//! the window is minimised the host stops copying pixels instead of buffering
//! them, and the sink's back-pressure never reaches the lighting loop.

use serde::{Deserialize, Serialize};

pub const PIPE_NAME: &str = r"\\.\pipe\ATK.ChromaBridge.v1";

/// Pipe name for a named instance.
///
/// Tests and soak runs need their own pipe: with one name, the first host to
/// claim it wins and every other process silently talks to the wrong bridge -
/// or, more often, times out and looks like a bug in the client.
pub fn pipe_name_for(instance: Option<&str>) -> String {
    match instance {
        None => PIPE_NAME.to_string(),
        Some(id) if id.is_empty() => PIPE_NAME.to_string(),
        Some(id) => format!(r"\\.\pipe\ATK.ChromaBridge.v1.{id}"),
    }
}
pub const PROTOCOL_VERSION: u32 = 1;
/// Longest message either side will accept. A 16 MiB cap is generous for a
/// settings document and small enough that a corrupt frame cannot exhaust memory.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Request {
    /// First message on a connection.
    Hello {
        client: String,
        version: u32,
    },
    Status,
    Preview,
    Settings,
    /// Replace the whole settings document.
    ApplySettings {
        settings: String,
    },
    /// Which device to drive.
    SelectDevice {
        backend: String,
        model_id: String,
        hid_path: Option<String>,
    },
    /// Enumerate HID collections and simulated devices.
    Scan,
    /// Read the board's status block now (six round trips).
    RefreshDeviceStatus,
    /// Hand the board back to its own effect.
    Release,
    /// Capture the board's own lighting block so `Release` can restore it.
    CaptureBaseline,
    /// Start or stop the loop.
    SetPaused {
        paused: bool,
    },
    /// Switch source kind without touching anything else.
    SetSource {
        kind: String,
    },
    /// A simulated-device fault injection, for testing the reconnect path.
    MockDisconnect {
        reconnect_after_ms: u64,
    },
    /// Everything a support report needs.
    Diagnostics,
    /// Tail the host's in-memory log ring, starting after the given sequence.
    Logs {
        since: u64,
    },
    /// Read or change whether the host starts with the session.
    SetAutostart {
        enabled: bool,
    },
    /// Where the host writes its log file, so the UI can offer "open folder".
    LogPath,
    /// Everything the Chroma access page shows, read from this machine.
    ChromaAccess,
    /// Turn the virtual LampArray device advertisement on or off.
    SetVirtualDevice {
        enabled: bool,
    },
    /// Choose which topology the virtual LampArray advertises.
    SetTopology {
        topology: String,
    },
    /// Read-only verification on the currently attached hardware handle.
    VerifyDevice,
    /// Start a user-triggered bounded hardware write test (max 5000 ms).
    StartBoundedTest {
        mode: crate::velota_output::BoundedTestMode,
        duration_ms: u64,
    },
    /// Explicitly stop any active bounded test; keyboard restores via timeout.
    StopBoundedTest,
    /// Flash `ATK-Zero-Lab.uf2` onto a mounted `RPI-RP2` BOOTSEL drive.
    FlashRp2040 {
        uf2_path: Option<String>,
    },
    /// Fetch color-capable `light.*` entities and light groups from Home Assistant.
    HaFetchLights {
        url: String,
        token: String,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Response {
    Hello {
        version: u32,
        host_version: String,
    },
    Ok,
    Error {
        message: String,
    },
    Status {
        status: crate::engine::BridgeStatus,
        session_stats: Option<atk_hid::SessionStats>,
    },
    Preview(Box<crate::ipc::Preview>),
    Settings {
        json: String,
    },
    Devices {
        devices: Vec<DeviceEntry>,
    },
    Diagnostics {
        json: String,
    },
    Logs {
        entries: Vec<LogEntry>,
        /// Pass this back as the next `since` value.
        next: u64,
    },
    Autostart {
        enabled: bool,
        /// The value written to the Run key, or the reason it could not be.
        detail: String,
    },
    LogPath {
        path: String,
        directory: String,
        exists: bool,
    },
    /// The real Chroma-access picture. `access` is a JSON object with the
    /// sections the UI reads: razer_service, lamparray, driver, studio,
    /// virtual_device, topologies, verification.
    ChromaAccess {
        supported: bool,
        unavailable: Option<String>,
        access: serde_json::Value,
    },
    /// Color-capable Home Assistant lights and light groups.
    HaLights {
        lights: Vec<crate::ha_sink::HaLightEntity>,
    },
}

/// One line of the host's log ring.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LogEntry {
    /// Monotonic sequence within this host process.
    pub seq: u64,
    /// Milliseconds since the host started.
    pub ts_ms: u64,
    /// Wall clock, unix milliseconds.
    pub unix_ms: u64,
    pub level: String,
    pub target: String,
    pub message: String,
}

/// One device the host can drive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub model_id: String,
    pub name: String,
    pub backend: String,
    pub simulated: bool,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub product_string: Option<String>,
    pub hid_path: Option<String>,
    /// True when the match relied on a product string rather than a catalogued id.
    pub matched_by_hint: bool,
}

/// A rendered frame, ready to draw.
///
/// `colors` is plane-major: `plane * led_count + led`, each entry `0xRRGGBB`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub seq: u64,
    pub planes: usize,
    pub led_count: usize,
    pub colors: Vec<u32>,
    /// Layout snapshot, so a UI that just connected can draw immediately.
    pub keys: Vec<PreviewKey>,
    pub width_u: f32,
    pub simulated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewKey {
    pub code: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub led_upper: Option<u16>,
    pub led_lower: Option<u16>,
}

impl Preview {
    pub fn from_frame(
        seq: u64,
        frame: &lighting_engine::Frame,
        model: &device_models::DeviceModel,
        simulated: bool,
    ) -> Self {
        let colors = frame
            .pixels()
            .iter()
            .map(|pixel| ((pixel[0] as u32) << 16) | ((pixel[1] as u32) << 8) | pixel[2] as u32)
            .collect();
        Self {
            seq,
            planes: frame.planes(),
            led_count: frame.led_count(),
            colors,
            keys: model
                .keys
                .iter()
                .map(|key| PreviewKey {
                    code: key.code.clone(),
                    label: key.label.clone(),
                    x: key.x,
                    y: key.y,
                    w: key.w,
                    h: key.h,
                    led_upper: key.led_upper,
                    led_lower: key.led_lower,
                })
                .collect(),
            width_u: model.identity.width_u,
            simulated,
        }
    }

    pub fn color(&self, plane: usize, led: u16) -> u32 {
        let index = plane * self.led_count + led as usize;
        self.colors.get(index).copied().unwrap_or(0)
    }
}

/// Encode one message with its length prefix.
pub fn encode<T: Serialize>(message: &T) -> std::io::Result<Vec<u8>> {
    let body = serde_json::to_vec(message)?;
    if body.len() > MAX_MESSAGE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "message of {} bytes exceeds the {MAX_MESSAGE}-byte limit",
                body.len()
            ),
        ));
    }
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Decode a length prefix into the size of the body that follows.
pub fn decode_length(prefix: [u8; 4]) -> std::io::Result<usize> {
    let length = u32::from_le_bytes(prefix) as usize;
    if length > MAX_MESSAGE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("declared length {length} exceeds the {MAX_MESSAGE}-byte limit"),
        ));
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_round_trips_through_json() {
        let request = Request::SelectDevice {
            backend: "simulated".into(),
            model_id: "velota-fuzzy63-v2-mock".into(),
            hid_path: None,
        };
        let text = serde_json::to_string(&request).unwrap();
        assert!(text.contains("\"op\":\"select-device\""), "{text}");
        let back: Request = serde_json::from_str(&text).unwrap();
        matches!(back, Request::SelectDevice { .. });
    }

    #[test]
    fn encode_prefixes_the_exact_body_length() {
        let bytes = encode(&Request::Status).unwrap();
        let length = decode_length([bytes[0], bytes[1], bytes[2], bytes[3]]).unwrap();
        assert_eq!(length, bytes.len() - 4);
        let body: Request = serde_json::from_slice(&bytes[4..]).unwrap();
        matches!(body, Request::Status);
    }

    #[test]
    fn an_absurd_length_is_refused_before_allocating() {
        let error = decode_length(u32::MAX.to_le_bytes()).unwrap_err();
        assert!(error.to_string().contains("exceeds"));
    }

    #[test]
    fn preview_keeps_plane_major_order() {
        let model = device_models::builtin_models().unwrap().remove(0);
        let mut frame = lighting_engine::Frame::new(2, model.lighting.led_count as usize);
        frame.set(0, 0, lighting_engine::Rgb8::new(0x11, 0x22, 0x33));
        frame.set(1, 0, lighting_engine::Rgb8::new(0x44, 0x55, 0x66));

        let preview = Preview::from_frame(1, &frame, &model, false);
        assert_eq!(preview.color(0, 0), 0x112233);
        assert_eq!(preview.color(1, 0), 0x445566);
        assert_eq!(preview.keys.len(), model.keys.len());
    }
}

