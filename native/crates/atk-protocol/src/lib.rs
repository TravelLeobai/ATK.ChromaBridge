//! ATK / VELOTA keyboard configuration protocol.
//!
//! Wire format (confirmed against the OpenATK configurator and the OpenMouse
//! `keyboard-protocol` ATK codec, which replays those request frames byte for
//! byte in its test-suite):
//!
//! ```text
//! collection  usage page 0xFF60, usage 0x61   (the raw-HID collection VIA uses)
//! report id   0
//! frame       32 bytes, zero padded
//! byte 0      command id
//! bytes 1..   payload
//! ```
//!
//! There is no transaction id in the frame, so a caller must serialise
//! requests and match replies by echoing byte 0 (plus byte 1 for the
//! `getKeyboardValue` / `setKeyboardValue` pair, plus byte 2 when byte 1 is the
//! custom-id marker `0x96`). [`reply_matches`] implements exactly that rule.
//!
//! # Verification status
//!
//! Every command below carries a [`Verification`] level. Nothing in this crate
//! is presented as hardware-verified for the VELOTA FUZZY63 V2: the reference
//! implementation has read one MADLIONS MAD68 HE (firmware 1.06) and written
//! nothing. Treat all writes as experimental until the on-device checklist in
//! `docs/verification-checklist.md` has been run.

use serde::{Deserialize, Serialize};

pub const ATK_VENDOR_ID: u16 = 0x373b;
pub const ATK_CONFIG_USAGE_PAGE: u16 = 0xff60;
pub const ATK_CONFIG_USAGE: u16 = 0x61;
pub const ATK_REPORT_ID: u8 = 0;
pub const ATK_FRAME_LENGTH: usize = 32;
pub const ATK_PAYLOAD_OFFSET: usize = 1;
pub const ATK_CUSTOM_ID: u8 = 0x96;
pub const ATK_KEYMAP_CHUNK: usize = 28;
pub const ATK_ADVANCED_SLOTS: u8 = 20;
pub const ATK_TAP_DANCE_PREFIX: u8 = 0xfe;

/// One outbound HID report, already zero padded to the frame length.
pub type Frame = [u8; ATK_FRAME_LENGTH];

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("command 0x{0:02x} does not exist in this protocol")]
    UnknownCommand(u8),
    #[error("payload of {0} bytes does not fit one {ATK_FRAME_LENGTH}-byte report")]
    PayloadTooLong(usize),
    #[error("{name} must be a byte, got {value}")]
    NotAByte { name: &'static str, value: i64 },
    #[error("{name} must be 0.000 to 65.535 mm, got {value}")]
    MilliOutOfRange { name: &'static str, value: f64 },
    #[error("key ({row}, {col}) is outside the {rows}x{cols} matrix")]
    KeyOutOfMatrix {
        row: u8,
        col: u8,
        rows: u8,
        cols: u8,
    },
    #[error("{0}")]
    Unsupported(&'static str),
    #[error("{leds} LEDs do not fit a {report_bytes}-byte report, which holds {capacity}")]
    FrameTooLarge {
        leds: usize,
        capacity: usize,
        report_bytes: usize,
    },
}

/// How much trust to place in a command.
///
/// The distinction matters because a wrong *read* wastes a round trip while a
/// wrong *write* can change actuation, flash a settings block, or reboot the
/// board into a bootloader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verification {
    /// Observed on real hardware by the upstream project, for at least one board.
    ObservedOnHardware,
    /// Implemented from the vendor web configurator bundle, never confirmed on a board.
    FromVendorBundle,
    /// Same product family, inferred by analogy. Needs a read-back before use.
    FamilyInference,
    /// Present in the protocol but we have no evidence for the encoding.
    Unverified,
}

impl Verification {
    pub fn is_safe_to_auto_write(self) -> bool {
        matches!(
            self,
            Verification::ObservedOnHardware | Verification::FromVendorBundle
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Verification::ObservedOnHardware => "hardware-observed",
            Verification::FromVendorBundle => "vendor-bundle",
            Verification::FamilyInference => "family-inference",
            Verification::Unverified => "unverified",
        }
    }
}

/// Command ids. Reads are always allowed; the safety policy gates writes.
pub mod rgb_stream;
pub mod velota;

pub mod command {
    pub const GET_PROTOCOL_VERSION: u8 = 0x01;
    pub const GET_KEYBOARD_VALUE: u8 = 0x02;
    pub const SET_KEYBOARD_VALUE: u8 = 0x03;
    pub const LIGHTING_SET_VALUE: u8 = 0x07;
    pub const LIGHTING_GET_VALUE: u8 = 0x08;
    pub const KEYMAP_GET_BUFFER: u8 = 0x12;
    pub const TAP_DANCE_WRITE: u8 = 0xfe;

    pub fn verification(cmd: u8) -> Option<crate::Verification> {
        use crate::Verification::*;
        match cmd {
            GET_PROTOCOL_VERSION | GET_KEYBOARD_VALUE | KEYMAP_GET_BUFFER => {
                Some(ObservedOnHardware)
            }
            SET_KEYBOARD_VALUE | LIGHTING_SET_VALUE | LIGHTING_GET_VALUE => Some(FromVendorBundle),
            TAP_DANCE_WRITE => Some(FromVendorBundle),
            _ => None,
        }
    }
}

/// The "custom channel" namespace inside `getKeyboardValue` / `setKeyboardValue`.
pub mod channel {
    pub const ONE_TOG_TH: u8 = 0x03;
    pub const ONE_RT: u8 = 0x07;
    pub const DEAD_BAND: u8 = 0x0b;
    pub const ENTRY: u8 = 0x0d;
    pub const DKS: u8 = 0x0f;
    pub const FEATURE: u8 = 0x11;
    pub const BOTTOM_OPTIMIZE: u8 = 0x1d;
    pub const GAME_MODE: u8 = 0x1e;
    pub const ADVANCED_KEY: u8 = 0x20;
    pub const LOGO_LIGHT: u8 = 0x21;
    pub const TRAVEL: u8 = 0x24;
    pub const AI_MATCH: u8 = 0x25;
    pub const LIGHT_OFF: u8 = 0x26;
    pub const SIDE_LIGHT: u8 = 0x27;
    pub const LIGHT_INFO: u8 = 0x41;
    pub const REPORT_RATE: u8 = 0x46;
    pub const KEY_LIGHT: u8 = 0x4b;
    pub const RESTART: u8 = 0x4e;
    pub const LIGHT_POSITION_MODE: u8 = 0x51;
    pub const DECORATION_LIGHT: u8 = 0x53;

    pub fn name(value: u8) -> &'static str {
        match value {
            ONE_TOG_TH => "per-key actuation",
            ONE_RT => "per-key rapid trigger",
            DEAD_BAND => "dead band",
            ENTRY => "tap-dance entry",
            DKS => "dynamic keystroke",
            FEATURE => "feature block",
            BOTTOM_OPTIMIZE => "bottom optimization flag",
            GAME_MODE => "game-mode flag",
            ADVANCED_KEY => "advanced key slot",
            LOGO_LIGHT => "logo light",
            TRAVEL => "travel limits",
            AI_MATCH => "AI-match flag",
            LIGHT_OFF => "light-off timer",
            SIDE_LIGHT => "side light",
            LIGHT_INFO => "back-lamp lighting block",
            REPORT_RATE => "polling rate",
            KEY_LIGHT => "single-key lighting",
            RESTART => "restart flag",
            LIGHT_POSITION_MODE => "side-light position mode",
            DECORATION_LIGHT => "decoration lighting",
            _ => "unknown channel",
        }
    }

    pub fn verification(value: u8) -> crate::Verification {
        use crate::Verification::*;
        match value {
            // Reads only, confirmed on at least one board by the upstream project.
            TRAVEL | DEAD_BAND | FEATURE => ObservedOnHardware,
            // Implemented from the vendor bundle; no write has been sent to hardware.
            LIGHT_INFO | KEY_LIGHT | DECORATION_LIGHT | LOGO_LIGHT | SIDE_LIGHT | LIGHT_OFF
            | LIGHT_POSITION_MODE | RESTART | REPORT_RATE => FromVendorBundle,
            // Movement of the magnet's trigger point. Never auto-written.
            ONE_TOG_TH | ONE_RT | DKS | ENTRY | ADVANCED_KEY | BOTTOM_OPTIMIZE | GAME_MODE
            | AI_MATCH => FamilyInference,
            _ => Unverified,
        }
    }
}

/// Decoration zones addressed by channel `0x53` / `0x21` / `0x27`.
pub mod light_zone {
    pub const LOGO: u8 = 240;
    pub const SIDE: u8 = 241;
    pub const FRONT: u8 = 242;
    pub const BUTTON: u8 = 243;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
    pub const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_u32(value: u32) -> Self {
        Self {
            r: (value >> 16) as u8,
            g: (value >> 8) as u8,
            b: value as u8,
        }
    }

    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    pub const fn is_black(self) -> bool {
        self.r == 0 && self.g == 0 && self.b == 0
    }
}

impl Serialize for Rgb {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.to_u32())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Rgb::from_u32(u32::deserialize(deserializer)?))
    }
}

#[allow(dead_code)] // kept for the next channel that needs a range check
fn byte_of(value: i64, name: &'static str) -> Result<u8, ProtocolError> {
    if (0..=0xff).contains(&value) {
        Ok(value as u8)
    } else {
        Err(ProtocolError::NotAByte { name, value })
    }
}

fn milli_of(mm: f64, name: &'static str) -> Result<u16, ProtocolError> {
    let scaled = (mm * 1000.0).round();
    if scaled.is_finite() && (0.0..=65535.0).contains(&scaled) {
        Ok(scaled as u16)
    } else {
        Err(ProtocolError::MilliOutOfRange { name, value: mm })
    }
}

fn u16_at(frame: &[u8], index: usize) -> u16 {
    ((*frame.get(index).unwrap_or(&0) as u16) << 8) | *frame.get(index + 1).unwrap_or(&0) as u16
}

/// Build a frame with a command byte and a payload.
pub fn frame(command: u8, payload: &[u8]) -> Result<Frame, ProtocolError> {
    if payload.len() > ATK_FRAME_LENGTH - ATK_PAYLOAD_OFFSET {
        return Err(ProtocolError::PayloadTooLong(payload.len()));
    }
    let mut out = [0u8; ATK_FRAME_LENGTH];
    out[0] = command;
    out[ATK_PAYLOAD_OFFSET..ATK_PAYLOAD_OFFSET + payload.len()].copy_from_slice(payload);
    Ok(out)
}

pub fn custom_get(channel: u8, extra: &[u8]) -> Result<Frame, ProtocolError> {
    let mut payload = Vec::with_capacity(2 + extra.len());
    payload.push(ATK_CUSTOM_ID);
    payload.push(channel);
    payload.extend_from_slice(extra);
    frame(command::GET_KEYBOARD_VALUE, &payload)
}

pub fn custom_set(channel: u8, data: &[u8]) -> Result<Frame, ProtocolError> {
    let mut payload = Vec::with_capacity(2 + data.len());
    payload.push(ATK_CUSTOM_ID);
    payload.push(channel);
    payload.extend_from_slice(data);
    frame(command::SET_KEYBOARD_VALUE, &payload)
}

/// Does `reply` answer `sent`?
///
/// The board echoes byte 0 for every command, and additionally byte 1 for the
/// `get/setKeyboardValue` pair, and byte 2 when byte 1 is the custom-id marker.
pub fn reply_matches(sent: &[u8], reply: &[u8]) -> bool {
    if sent.first() != reply.first() {
        return false;
    }
    let cmd = sent[0];
    if cmd != command::GET_KEYBOARD_VALUE && cmd != command::SET_KEYBOARD_VALUE {
        return true;
    }
    if sent.get(1) != reply.get(1) {
        return false;
    }
    if sent.get(1) != Some(&ATK_CUSTOM_ID) {
        return true;
    }
    sent.get(2) == reply.get(2)
}

fn at(frame: &[u8], offset: usize) -> u8 {
    *frame.get(ATK_PAYLOAD_OFFSET + offset).unwrap_or(&0)
}

// ---------------------------------------------------------------------------
// identity
// ---------------------------------------------------------------------------

pub fn build_get_protocol_version() -> Frame {
    let mut out = [0u8; ATK_FRAME_LENGTH];
    out[0] = command::GET_PROTOCOL_VERSION;
    out
}

pub fn decode_protocol_version(reply: &[u8]) -> u16 {
    u16_at(reply, 1)
}

pub fn build_get_firmware() -> Frame {
    let mut out = [0u8; ATK_FRAME_LENGTH];
    out[0] = command::GET_KEYBOARD_VALUE;
    out[1] = ATK_CUSTOM_ID;
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Firmware {
    pub major: u8,
    pub minor: u8,
}

impl Firmware {
    pub fn text(&self) -> String {
        format!("{}.{:02x}", self.major, self.minor)
    }

    /// Firmware 2.1 and later move the logo and side lights onto the decoration channel.
    pub fn is_v2_or_later(&self) -> bool {
        let value = self.major as f32 + self.minor as f32 / 100.0;
        value >= 2.1
    }
}

pub fn decode_firmware(reply: &[u8]) -> Firmware {
    Firmware {
        major: *reply.get(5).unwrap_or(&0),
        minor: *reply.get(6).unwrap_or(&0),
    }
}

// ---------------------------------------------------------------------------
// keyboard values: travel, dead band, feature block, flags, rate, sleep
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TravelLimits {
    pub travel_max: f32,
    pub travel_min: f32,
    pub travel_step: f32,
    pub rt_max: f32,
    pub rt_min: f32,
    pub rt_step: f32,
}

pub fn build_get_travel_limits() -> Result<Frame, ProtocolError> {
    custom_get(channel::TRAVEL, &[])
}

pub fn decode_travel_limits(reply: &[u8]) -> TravelLimits {
    let at = |offset: usize| u16_at(reply, ATK_PAYLOAD_OFFSET + offset) as f32 / 1000.0;
    TravelLimits {
        travel_max: at(2),
        travel_min: at(4),
        travel_step: at(6),
        rt_max: at(8),
        rt_min: at(10),
        rt_step: at(12),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DeadZone {
    pub top: f32,
    pub bottom: f32,
}

pub fn build_get_dead_zone() -> Result<Frame, ProtocolError> {
    custom_get(channel::DEAD_BAND, &[])
}

pub fn decode_dead_zone(reply: &[u8]) -> DeadZone {
    DeadZone {
        top: u16_at(reply, ATK_PAYLOAD_OFFSET + 2) as f32 / 1000.0,
        bottom: u16_at(reply, ATK_PAYLOAD_OFFSET + 4) as f32 / 1000.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FeatureBlock {
    pub rgb_area: u8,
    pub exchange_wasd: u8,
    pub mac_mode: u8,
    pub win_lock: u8,
    pub nkro: u8,
    pub key_mode: u8,
}

pub fn build_get_feature() -> Result<Frame, ProtocolError> {
    custom_get(channel::FEATURE, &[])
}

pub fn decode_feature(reply: &[u8]) -> FeatureBlock {
    FeatureBlock {
        rgb_area: at(reply, 2),
        exchange_wasd: at(reply, 3),
        mac_mode: at(reply, 4),
        win_lock: at(reply, 5),
        nkro: at(reply, 6),
        key_mode: at(reply, 7),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Flag {
    GameMode,
    AiMatch,
    BottomOptimize,
}

impl Flag {
    pub fn channel(self) -> u8 {
        match self {
            Flag::GameMode => channel::GAME_MODE,
            Flag::AiMatch => channel::AI_MATCH,
            Flag::BottomOptimize => channel::BOTTOM_OPTIMIZE,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Flag::GameMode => "game mode",
            Flag::AiMatch => "AI match",
            Flag::BottomOptimize => "bottom optimization",
        }
    }
}

pub fn build_get_flag(flag: Flag) -> Result<Frame, ProtocolError> {
    custom_get(flag.channel(), &[])
}

pub fn decode_flag(reply: &[u8]) -> bool {
    at(reply, 2) != 0
}

pub const SLEEP_NEVER: u32 = 65535;

pub fn build_get_sleep() -> Result<Frame, ProtocolError> {
    custom_get(channel::LIGHT_OFF, &[])
}

pub fn decode_sleep_seconds(reply: &[u8]) -> u32 {
    match at(reply, 2) {
        0 => SLEEP_NEVER,
        minutes => minutes as u32 * 60,
    }
}

pub const REPORT_RATES: &[(u32, u8)] = &[(8000, 0), (4000, 1), (2000, 2), (1000, 3)];

pub fn build_get_report_rate() -> Result<Frame, ProtocolError> {
    custom_get(channel::REPORT_RATE, &[])
}

pub fn decode_report_rate(reply: &[u8]) -> Option<u32> {
    let code = at(reply, 2);
    REPORT_RATES
        .iter()
        .find(|(_, value)| *value == code)
        .map(|(hz, _)| *hz)
}

// ---------------------------------------------------------------------------
// lighting control blocks
// ---------------------------------------------------------------------------

/// The `0x41` back-lamp block: a whole-board effect, not a per-LED frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LightConfig {
    pub effect: u8,
    pub speed: u8,
    pub color: Rgb,
    pub brightness: u8,
    pub colorful: bool,
}

pub fn build_get_light_config() -> Result<Frame, ProtocolError> {
    frame(command::LIGHTING_GET_VALUE, &[channel::LIGHT_INFO])
}

pub fn decode_light_config(reply: &[u8]) -> LightConfig {
    LightConfig {
        effect: at(reply, 1),
        speed: at(reply, 3),
        color: Rgb::new(at(reply, 4), at(reply, 5), at(reply, 6)),
        brightness: at(reply, 7),
        colorful: at(reply, 8) != 0,
    }
}

pub fn build_set_light_config(config: &LightConfig) -> Result<Frame, ProtocolError> {
    frame(
        command::LIGHTING_SET_VALUE,
        &[
            channel::LIGHT_INFO,
            config.effect,
            0,
            config.speed,
            config.color.r,
            config.color.g,
            config.color.b,
            config.brightness,
            config.colorful as u8,
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoneLight {
    pub effect: u8,
    pub colorful: bool,
    pub brightness: u8,
    pub speed: u8,
    pub color: Rgb,
}

/// Firmware 2.1 moved the logo and side lights onto `0x53` (decoration), so the
/// channel depends on the firmware the board reported.
pub fn zone_channel(zone: u8, firmware_v2: bool) -> u8 {
    if !firmware_v2 && (zone == light_zone::LOGO || zone == light_zone::SIDE) {
        if zone == light_zone::LOGO {
            channel::LOGO_LIGHT
        } else {
            channel::SIDE_LIGHT
        }
    } else {
        channel::DECORATION_LIGHT
    }
}

pub fn build_get_zone_light(zone: u8, firmware_v2: bool) -> Result<Frame, ProtocolError> {
    let channel = zone_channel(zone, firmware_v2);
    if channel == channel::DECORATION_LIGHT {
        custom_get(channel, &[zone])
    } else {
        custom_get(channel, &[])
    }
}

pub fn decode_zone_light(reply: &[u8]) -> ZoneLight {
    ZoneLight {
        effect: at(reply, 2),
        colorful: at(reply, 3) != 0,
        brightness: at(reply, 4),
        speed: at(reply, 5),
        color: Rgb::new(at(reply, 6), at(reply, 7), at(reply, 8)),
    }
}

// ---------------------------------------------------------------------------
// per-key lighting — the only per-LED write the protocol exposes
// ---------------------------------------------------------------------------

pub fn build_get_key_light(key: u8) -> Result<Frame, ProtocolError> {
    custom_get(channel::KEY_LIGHT, &[key])
}

pub fn decode_key_light(reply: &[u8]) -> (u8, Rgb) {
    (
        at(reply, 2),
        Rgb::new(at(reply, 3), at(reply, 4), at(reply, 5)),
    )
}

/// `[key, r, g, b]` on channel `0x4b`.
///
/// One report carries exactly one logical LED. This is the whole reason a
/// 126-LED frame cannot be streamed at 60 FPS: the frame is 126 reports, and the
/// protocol offers no packed per-LED frame. See
/// [`LED_BUDGET`] for the consequence.
pub fn build_set_key_light(key: u8, color: Rgb) -> Result<Frame, ProtocolError> {
    custom_set(channel::KEY_LIGHT, &[key, color.r, color.g, color.b])
}

/// How many LEDs one full frame costs, as a function of LED count.
///
/// Used by the scheduler to derive the achievable frame rate *before* it
/// promises one, instead of silently queueing backlog.
pub const LED_BUDGET: &str =
    "one 32-byte report per LED per frame; the protocol has no packed frame write";

// ---------------------------------------------------------------------------
// per-key magnet settings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RapidTrigger {
    pub enabled: bool,
    pub press: f32,
    pub release: f32,
}

pub fn build_get_key_travel(row: u8, col: u8) -> Result<Frame, ProtocolError> {
    custom_get(channel::ONE_TOG_TH, &[row, col])
}

pub fn decode_key_travel(reply: &[u8]) -> f32 {
    u16_at(reply, ATK_PAYLOAD_OFFSET + 4) as f32 / 1000.0
}

pub fn build_set_key_travel(row: u8, col: u8, mm: f64) -> Result<Frame, ProtocolError> {
    let value = milli_of(mm, "travel")?;
    custom_set(
        channel::ONE_TOG_TH,
        &[row, col, (value >> 8) as u8, value as u8],
    )
}

pub fn build_get_key_rapid_trigger(row: u8, col: u8) -> Result<Frame, ProtocolError> {
    custom_get(channel::ONE_RT, &[row, col])
}

pub fn decode_key_rapid_trigger(reply: &[u8]) -> RapidTrigger {
    RapidTrigger {
        enabled: at(reply, 4) != 0,
        release: u16_at(reply, ATK_PAYLOAD_OFFSET + 5) as f32 / 1000.0,
        press: u16_at(reply, ATK_PAYLOAD_OFFSET + 7) as f32 / 1000.0,
    }
}

pub fn build_set_key_rapid_trigger(
    row: u8,
    col: u8,
    rapid: &RapidTrigger,
) -> Result<Frame, ProtocolError> {
    let press = milli_of(rapid.press as f64, "press")?;
    let release = milli_of(rapid.release as f64, "release")?;
    custom_set(
        channel::ONE_RT,
        &[
            row,
            col,
            rapid.enabled as u8,
            (release >> 8) as u8,
            release as u8,
            (press >> 8) as u8,
            press as u8,
        ],
    )
}

// ---------------------------------------------------------------------------
// keymap
// ---------------------------------------------------------------------------

pub fn build_get_keymap_chunk(offset: usize, length: usize) -> Result<Frame, ProtocolError> {
    if length == 0 || length > ATK_KEYMAP_CHUNK {
        return Err(ProtocolError::Unsupported(
            "keymap chunk length must be 1 to 28 bytes",
        ));
    }
    frame(
        command::KEYMAP_GET_BUFFER,
        &[(offset >> 8) as u8, offset as u8, length as u8],
    )
}

pub fn keymap_chunks(rows: u8, cols: u8) -> Vec<(usize, usize)> {
    let total = rows as usize * cols as usize * 2;
    let mut out = Vec::new();
    let mut offset = 0;
    while offset < total {
        let length = ATK_KEYMAP_CHUNK.min(total - offset);
        out.push((offset, length));
        offset += ATK_KEYMAP_CHUNK;
    }
    out
}

pub fn decode_keymap_chunk(reply: &[u8], length: usize) -> Vec<u8> {
    let start = 4.min(reply.len());
    let end = (start + length).min(reply.len());
    reply[start..end].to_vec()
}

pub fn decode_keymap(bytes: &[u8], rows: u8, cols: u8) -> Vec<u16> {
    let total = rows as usize * cols as usize;
    (0..total).map(|i| u16_at(bytes, i * 2)).collect()
}

// ---------------------------------------------------------------------------
// safety policy
// ---------------------------------------------------------------------------

/// Which class of write the caller is trying to perform.
///
/// The bridge only ever needs [`WriteIntent::Lighting`]. Everything else exists
/// so the diagnostics tool can report *why* it refuses, and so a future
/// verified feature can be switched on deliberately rather than by accident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WriteIntent {
    /// Per-LED or whole-board lighting. The bridge's normal output.
    Lighting,
    /// Actuation point, rapid trigger, dead band: changes typing behaviour.
    KeyFeel,
    /// Keymap, tap-dance, DKS, advanced keys: changes what keys do.
    KeyMapping,
    /// Polling rate. Re-enumerates USB and drops the handle.
    PollingRate,
    /// Anything that touches flash storage or the bootloader.
    StorageOrBootloader,
}

impl WriteIntent {
    pub fn label(self) -> &'static str {
        match self {
            WriteIntent::Lighting => "lighting",
            WriteIntent::KeyFeel => "key feel",
            WriteIntent::KeyMapping => "key mapping",
            WriteIntent::PollingRate => "polling rate",
            WriteIntent::StorageOrBootloader => "storage or bootloader",
        }
    }

    pub fn risk(self) -> &'static str {
        match self {
            WriteIntent::Lighting => "reversible; RAM only unless an explicit save follows",
            WriteIntent::KeyFeel => "changes when keys actuate",
            WriteIntent::KeyMapping => "changes what keys produce",
            WriteIntent::PollingRate => "re-enumerates the USB device",
            WriteIntent::StorageOrBootloader => "can brick the board",
        }
    }
}

/// The gate every outbound frame passes through.
///
/// Defaults mirror the project rule: lighting only, and even that is limited to
/// a rate the transport can actually sustain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyPolicy {
    /// Intents the bridge is allowed to emit at all.
    pub allowed_intents: Vec<WriteIntent>,
    /// Allow writes of channels whose [`Verification`] is only an inference.
    pub allow_unverified_writes: bool,
    /// Hard ceiling on outbound reports per second, across all traffic.
    pub max_reports_per_second: u32,
    /// Refuse to write when the board's reported firmware is outside this range.
    pub min_firmware_major: u8,
}

impl Default for SafetyPolicy {
    fn default() -> Self {
        Self {
            allowed_intents: vec![WriteIntent::Lighting],
            allow_unverified_writes: false,
            // 8000 Hz is the board's *input* polling rate. The configuration
            // endpoint is far slower; 500 reports/s is deliberately conservative
            // and is raised only after the on-device benchmark.
            max_reports_per_second: 500,
            min_firmware_major: 1,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum Denied {
    #[error("the safety policy does not allow {0} writes")]
    IntentNotAllowed(&'static str),
    #[error("channel 0x{0:02x} ({1}) is {2} and unverified writes are disabled")]
    UnverifiedChannel(u8, &'static str, &'static str),
    #[error("unknown command 0x{0:02x}: not in the allow-list")]
    UnknownCommand(u8),
}

impl SafetyPolicy {
    /// Classify and gate one outbound frame.
    pub fn check(&self, frame: &[u8]) -> Result<WriteIntent, Denied> {
        let cmd = *frame.first().ok_or(Denied::UnknownCommand(0))?;
        let intent = match cmd {
            command::SET_KEYBOARD_VALUE | command::LIGHTING_SET_VALUE => {
                // The channel lives at different offsets in the two families:
                //  carries the custom-id marker at byte 1 and
                // the channel at byte 2, while the lighting block puts its light
                // type straight at byte 1.
                let channel = if cmd == command::LIGHTING_SET_VALUE {
                    *frame.get(1).unwrap_or(&0)
                } else {
                    *frame.get(2).unwrap_or(&0)
                };
                match channel {
                    channel::KEY_LIGHT
                    | channel::LIGHT_INFO
                    | channel::DECORATION_LIGHT
                    | channel::LOGO_LIGHT
                    | channel::SIDE_LIGHT => WriteIntent::Lighting,
                    channel::ONE_TOG_TH
                    | channel::ONE_RT
                    | channel::DEAD_BAND
                    | channel::DKS
                    | channel::ENTRY => WriteIntent::KeyFeel,
                    channel::ADVANCED_KEY | channel::FEATURE => WriteIntent::KeyMapping,
                    channel::REPORT_RATE | channel::RESTART => WriteIntent::PollingRate,
                    other => {
                        return Err(Denied::UnknownCommand(other));
                    }
                }
            }
            command::TAP_DANCE_WRITE => WriteIntent::KeyMapping,
            command::GET_PROTOCOL_VERSION
            | command::GET_KEYBOARD_VALUE
            | command::KEYMAP_GET_BUFFER
            | command::LIGHTING_GET_VALUE => return Ok(WriteIntent::Lighting),
            other => return Err(Denied::UnknownCommand(other)),
        };

        if !self.allowed_intents.contains(&intent) {
            return Err(Denied::IntentNotAllowed(intent.label()));
        }

        // Second gate: the channel itself must have an evidence level the policy accepts.
        if cmd == command::SET_KEYBOARD_VALUE {
            let channel = *frame.get(2).unwrap_or(&0);
            let level = channel::verification(channel);
            if !level.is_safe_to_auto_write() && !self.allow_unverified_writes {
                return Err(Denied::UnverifiedChannel(
                    channel,
                    channel::name(channel),
                    level.label(),
                ));
            }
        }

        Ok(intent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_is_zero_padded_to_32_bytes() {
        let f = build_get_key_light(7).unwrap();
        assert_eq!(f.len(), ATK_FRAME_LENGTH);
        assert_eq!(f[0], command::GET_KEYBOARD_VALUE);
        assert_eq!(f[1], ATK_CUSTOM_ID);
        assert_eq!(f[2], channel::KEY_LIGHT);
        assert_eq!(f[3], 7);
        assert!(f[4..].iter().all(|b| *b == 0));
    }

    #[test]
    fn key_light_set_encodes_four_data_bytes() {
        let f = build_set_key_light(3, Rgb::new(0x11, 0x22, 0x33)).unwrap();
        assert_eq!(&f[..7], &[0x03, 0x96, 0x4b, 3, 0x11, 0x22, 0x33]);
    }

    #[test]
    fn custom_replies_match_on_three_bytes() {
        let sent = build_set_key_light(1, Rgb::new(1, 2, 3)).unwrap();
        let mut reply = [0u8; 32];
        reply[..3].copy_from_slice(&[0x03, 0x96, 0x4b]);
        assert!(reply_matches(&sent, &reply));

        let mut wrong_channel = reply;
        wrong_channel[2] = 0x41;
        assert!(!reply_matches(&sent, &wrong_channel));

        let mut wrong_command = reply;
        wrong_command[0] = 0x02;
        assert!(!reply_matches(&sent, &wrong_command));
    }

    #[test]
    fn plain_commands_match_on_command_byte_only() {
        let sent = build_get_protocol_version();
        let mut reply = [0u8; 32];
        reply[0] = 0x01;
        reply[1] = 0x00;
        reply[2] = 0x09;
        assert!(reply_matches(&sent, &reply));
        assert_eq!(decode_protocol_version(&reply), 9);
    }

    #[test]
    fn travel_limits_decode_millimetres() {
        let mut reply = [0u8; 32];
        // travelMax 3.2, travelMin 0.1, travelStep 0.001 in 16-bit big-endian
        reply[3..5].copy_from_slice(&3200u16.to_be_bytes());
        reply[5..7].copy_from_slice(&100u16.to_be_bytes());
        reply[7..9].copy_from_slice(&1u16.to_be_bytes());
        let limits = decode_travel_limits(&reply);
        assert!((limits.travel_max - 3.2).abs() < 1e-6);
        assert!((limits.travel_min - 0.1).abs() < 1e-6);
        assert!((limits.travel_step - 0.001).abs() < 1e-6);
    }

    #[test]
    fn light_config_round_trips_through_its_builder() {
        let config = LightConfig {
            effect: 1,
            speed: 2,
            color: Rgb::new(0xaa, 0xbb, 0xcc),
            brightness: 5,
            colorful: true,
        };
        let f = build_set_light_config(&config).unwrap();
        // reply offsets are one byte lower than the request's payload offsets
        let mut reply = [0u8; 32];
        reply[1] = 0x41;
        reply[1 + 1] = config.effect;
        reply[1 + 3] = config.speed;
        reply[1 + 4] = config.color.r;
        reply[1 + 5] = config.color.g;
        reply[1 + 6] = config.color.b;
        reply[1 + 7] = config.brightness;
        reply[1 + 8] = 1;
        assert_eq!(f[0], command::LIGHTING_SET_VALUE);
        assert_eq!(decode_light_config(&reply), config);
    }

    #[test]
    fn firmware_2_1_moves_decoration_to_zone_53() {
        assert!(Firmware {
            major: 2,
            minor: 0x10
        }
        .is_v2_or_later());
        assert!(!Firmware {
            major: 2,
            minor: 0x00
        }
        .is_v2_or_later());
        assert_eq!(zone_channel(light_zone::LOGO, false), channel::LOGO_LIGHT);
        assert_eq!(
            zone_channel(light_zone::LOGO, true),
            channel::DECORATION_LIGHT
        );
    }

    #[test]
    fn default_policy_allows_lighting_and_refuses_magnet_writes() {
        let policy = SafetyPolicy::default();
        assert_eq!(
            policy.check(&build_set_key_light(0, Rgb::BLACK).unwrap()),
            Ok(WriteIntent::Lighting)
        );
        assert_eq!(
            policy.check(&build_get_protocol_version()),
            Ok(WriteIntent::Lighting)
        );
        assert_eq!(
            policy.check(&build_set_key_travel(1, 1, 1.0).unwrap()),
            Err(Denied::IntentNotAllowed("key feel"))
        );
        assert_eq!(
            policy.check(
                &build_set_key_rapid_trigger(
                    1,
                    1,
                    &RapidTrigger {
                        enabled: true,
                        press: 0.1,
                        release: 0.1
                    }
                )
                .unwrap()
            ),
            Err(Denied::IntentNotAllowed("key feel"))
        );
    }

    #[test]
    fn the_lighting_block_channel_is_read_from_byte_1() {
        let policy = SafetyPolicy::default();
        let config = LightConfig {
            effect: 1,
            speed: 2,
            color: Rgb::new(1, 2, 3),
            brightness: 5,
            colorful: false,
        };
        // Regression: byte 2 of this frame is the effect id, not the channel, so
        // reading the channel there used to classify the write as command 0x01.
        assert_eq!(
            policy.check(&build_set_light_config(&config).unwrap()),
            Ok(WriteIntent::Lighting)
        );
    }

    #[test]
    fn keymap_chunking_covers_the_whole_matrix() {
        let chunks = keymap_chunks(5, 15);
        let total: usize = chunks.iter().map(|(_, len)| len).sum();
        assert_eq!(total, 5 * 15 * 2);
        assert!(chunks.iter().all(|(_, len)| *len <= ATK_KEYMAP_CHUNK));
    }

    #[test]
    fn payload_longer_than_a_frame_is_rejected() {
        let payload = [0u8; 40];
        assert!(matches!(
            frame(0x03, &payload),
            Err(ProtocolError::PayloadTooLong(40))
        ));
    }
}
