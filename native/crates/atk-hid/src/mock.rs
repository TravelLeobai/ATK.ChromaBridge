//! A simulated FUZZY63 V2.
//!
//! This is not a stub: it answers the real request frames with the real reply
//! layouts, so everything above the transport — codec, session, policy,
//! scheduler, diff encoder, UI preview — runs against identical bytes with or
//! without a keyboard. What it cannot do is prove anything about the hardware,
//! and it says so through [`crate::session::SessionInfo::simulated`].
//!
//! Reachable failure modes are part of the simulator, because they are the ones
//! that will actually happen: latency, dropped reports, a timeout, a busy
//! window, a disconnect and a reconnect.

use crate::error::TransportError;
use crate::transport::Transport;
use atk_protocol as proto;
use atk_protocol::ATK_FRAME_LENGTH;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Knobs the UI and the CLI can turn.
#[derive(Debug, Clone)]
pub struct MockConfig {
    /// Base round-trip time per report.
    pub latency: Duration,
    /// Spread added to the round trip, 0 = none.
    pub jitter: Duration,
    /// Probability in 0..1 that one report is dropped and the caller times out once.
    pub drop_rate: f64,
    /// Probability in 0..1 that the device answers "busy" instead of the request.
    pub busy_rate: f64,
    /// How many reports per second the simulated USB link can absorb.
    pub reports_per_second: u32,
    /// Simulated firmware, reported by the firmware read.
    pub firmware: (u8, u8),
    /// Protocol version reported by command 0x01.
    pub protocol_version: u16,
    /// LED colours the simulated board currently holds.
    pub led_count: usize,
    /// Output report size the simulated endpoint declares.
    ///
    /// The batch colour path refuses to send a 384-byte frame to a 32-byte
    /// endpoint, so a test can exercise both sides of that check.
    pub output_report_len: u16,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            // 0.9 ms is the order of magnitude a 32-byte HID report takes on an
            // interrupt endpoint; it is an assumption, not a measurement.
            latency: Duration::from_micros(900),
            jitter: Duration::from_micros(300),
            drop_rate: 0.0,
            busy_rate: 0.0,
            reports_per_second: 1000,
            firmware: (2, 0x10),
            protocol_version: 9,
            led_count: 126,
            // The vendor driver sends 384-byte colour reports; the simulator
            // declares the same so the streaming path is reachable by default.
            output_report_len: 384,
        }
    }
}

/// Deterministic xorshift, so a seeded run is reproducible.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct MockState {
    leds: Vec<[u8; 3]>,
    light_config: proto::LightConfig,
    travel: proto::TravelLimits,
    dead_zone: proto::DeadZone,
    feature: proto::FeatureBlock,
    report_rate_code: u8,
    sleep_minutes: u8,
    connected: bool,
    rng: Rng,
    /// Rolling budget window for the simulated bandwidth limit.
    window_start: Instant,
    window_reports: u32,
    last_exchange: Option<Instant>,
}

pub struct MockTransport {
    config: MockConfig,
    state: Arc<Mutex<MockState>>,
    written: AtomicU64,
    read: AtomicU64,
    /// The last raw output reports, so a test can assert the exact bytes that
    /// reached the "device" rather than trusting a colour array that was never
    /// encoded.
    last_reports: Arc<Mutex<std::collections::VecDeque<Vec<u8>>>>,
    /// Injected faults, so tests and the UI can drive them on purpose.
    forced_disconnects: AtomicU64,
    /// An identity a test can attach so the simulator answers the pre-write
    /// identity check like a real handle would. `None` by default: the plain
    /// simulator proves nothing about hardware.
    identity: Option<crate::transport::DeviceIdentity>,
}

impl MockTransport {
    pub fn new(config: MockConfig) -> Self {
        Self::with_seed(config, 0x5eed_1234_abcd_0001)
    }

    pub fn with_seed(config: MockConfig, seed: u64) -> Self {
        let light_config = proto::LightConfig {
            effect: 1,
            speed: 2,
            color: proto::Rgb::new(0x30, 0x80, 0xff),
            brightness: 6,
            colorful: false,
        };
        let last_reports = Arc::new(Mutex::new(std::collections::VecDeque::with_capacity(8)));
        let state = MockState {
            leds: vec![[0u8, 0, 0]; config.led_count],
            light_config,
            travel: proto::TravelLimits {
                travel_max: 3.2,
                travel_min: 0.1,
                travel_step: 0.001,
                rt_max: 3.2,
                rt_min: 0.001,
                rt_step: 0.001,
            },
            dead_zone: proto::DeadZone {
                top: 0.1,
                bottom: 0.1,
            },
            feature: proto::FeatureBlock {
                rgb_area: 1,
                exchange_wasd: 0,
                mac_mode: 0,
                win_lock: 0,
                nkro: 1,
                key_mode: 0,
            },
            report_rate_code: 0,
            sleep_minutes: 0,
            connected: true,
            rng: Rng(seed),
            window_start: Instant::now(),
            window_reports: 0,
            last_exchange: None,
        };
        Self {
            config,
            state: Arc::new(Mutex::new(state)),
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
            last_reports,
            forced_disconnects: AtomicU64::new(0),
            identity: None,
        }
    }

    /// Attach an identity the simulated handle will report to the pre-write
    /// identity check. Tests use this to exercise both the matching and the
    /// mismatching case without any hardware.
    pub fn set_identity(&mut self, identity: crate::transport::DeviceIdentity) {
        self.identity = Some(identity);
    }

    /// Shared handle so a test or the UI can inspect what the "board" holds,
    /// or pull the plug on purpose.
    pub fn handle(&self) -> MockHandle {
        MockHandle {
            state: Arc::clone(&self.state),
            config: self.config.clone(),
            forced_disconnects: Arc::new(AtomicU64::new(
                self.forced_disconnects.load(Ordering::SeqCst),
            )),
        }
    }

    pub fn set_connected(&self, connected: bool) {
        self.state.lock().connected = connected;
    }

    /// Simulate an unplug: the next exchange fails as if the handle died.
    pub fn disconnect(&self) {
        self.state.lock().connected = false;
    }

    pub fn reconnect(&self) {
        self.state.lock().connected = true;
    }

    pub fn led_colors(&self) -> Vec<[u8; 3]> {
        self.state.lock().leds.clone()
    }

    fn bandlimited(&self, state: &mut MockState) -> bool {
        if self.config.reports_per_second == 0 {
            return false;
        }
        let now = Instant::now();
        if now.duration_since(state.window_start) >= Duration::from_secs(1) {
            state.window_start = now;
            state.window_reports = 0;
        }
        state.window_reports += 1;
        state.window_reports > self.config.reports_per_second
    }

    fn answer(
        state: &mut MockState,
        config: &MockConfig,
        frame: &[u8],
    ) -> Result<[u8; ATK_FRAME_LENGTH], TransportError> {
        let mut reply = [0u8; ATK_FRAME_LENGTH];
        let command = *frame.first().unwrap_or(&0);

        match command {
            proto::command::GET_PROTOCOL_VERSION => {
                reply[0] = command;
                reply[1..3].copy_from_slice(&config.protocol_version.to_be_bytes());
            }
            proto::command::GET_KEYBOARD_VALUE => {
                let channel = *frame.get(2).unwrap_or(&0);
                reply[0] = command;
                reply[1] = proto::ATK_CUSTOM_ID;
                reply[2] = channel;
                match channel {
                    // firmware read: no channel byte, version lives at 5 and 6
                    0 => {
                        reply[5] = config.firmware.0;
                        reply[6] = config.firmware.1;
                    }
                    proto::channel::TRAVEL => {
                        let t = &state.travel;
                        let put =
                            |reply: &mut [u8; ATK_FRAME_LENGTH], offset: usize, value: f32| {
                                let raw = (value * 1000.0).round() as u16;
                                let at = proto::ATK_PAYLOAD_OFFSET + offset;
                                reply[at..at + 2].copy_from_slice(&raw.to_be_bytes());
                            };
                        put(&mut reply, 2, t.travel_max);
                        put(&mut reply, 4, t.travel_min);
                        put(&mut reply, 6, t.travel_step);
                        put(&mut reply, 8, t.rt_max);
                        put(&mut reply, 10, t.rt_min);
                        put(&mut reply, 12, t.rt_step);
                    }
                    proto::channel::DEAD_BAND => {
                        let top = (state.dead_zone.top * 1000.0).round() as u16;
                        let bottom = (state.dead_zone.bottom * 1000.0).round() as u16;
                        reply[3..5].copy_from_slice(&top.to_be_bytes());
                        reply[5..7].copy_from_slice(&bottom.to_be_bytes());
                    }
                    proto::channel::FEATURE => {
                        let f = state.feature;
                        reply[3] = f.rgb_area;
                        reply[4] = f.exchange_wasd;
                        reply[5] = f.mac_mode;
                        reply[6] = f.win_lock;
                        reply[7] = f.nkro;
                        reply[8] = f.key_mode;
                    }
                    proto::channel::REPORT_RATE => {
                        reply[3] = state.report_rate_code;
                    }
                    proto::channel::LIGHT_OFF => {
                        reply[3] = state.sleep_minutes;
                    }
                    proto::channel::KEY_LIGHT => {
                        let key = *frame.get(3).unwrap_or(&0) as usize;
                        reply[3] = key as u8;
                        if let Some(color) = state.leds.get(key) {
                            reply[4..7].copy_from_slice(color);
                        }
                    }
                    _ => {
                        // Unknown read: acknowledge with zeros, like the board does.
                    }
                }
            }
            proto::command::SET_KEYBOARD_VALUE => {
                let channel = *frame.get(2).unwrap_or(&0);
                reply[0] = command;
                reply[1] = proto::ATK_CUSTOM_ID;
                reply[2] = channel;
                match channel {
                    proto::channel::KEY_LIGHT => {
                        let key = *frame.get(3).unwrap_or(&0) as usize;
                        if key >= state.leds.len() {
                            // The board rejects an out-of-range LED the way it
                            // rejects an out-of-range matrix position.
                            reply[2] = 0xff;
                        } else {
                            state.leds[key] = [frame[4], frame[5], frame[6]];
                        }
                    }
                    proto::channel::REPORT_RATE => {
                        state.report_rate_code = *frame.get(3).unwrap_or(&0);
                    }
                    proto::channel::LIGHT_OFF => {
                        state.sleep_minutes = *frame.get(3).unwrap_or(&0);
                    }
                    proto::channel::FEATURE => {
                        state.feature.rgb_area = *frame.get(3).unwrap_or(&0);
                    }
                    _ => {}
                }
            }
            proto::command::LIGHTING_GET_VALUE => {
                reply[0] = command;
                let config = state.light_config;
                reply[1] = proto::channel::LIGHT_INFO;
                reply[2] = config.effect;
                reply[4] = config.speed;
                reply[5] = config.color.r;
                reply[6] = config.color.g;
                reply[7] = config.color.b;
                reply[8] = config.brightness;
                reply[9] = config.colorful as u8;
            }
            proto::command::LIGHTING_SET_VALUE => {
                let new = proto::LightConfig {
                    effect: *frame.get(2).unwrap_or(&0),
                    speed: *frame.get(4).unwrap_or(&0),
                    color: proto::Rgb::new(
                        *frame.get(5).unwrap_or(&0),
                        *frame.get(6).unwrap_or(&0),
                        *frame.get(7).unwrap_or(&0),
                    ),
                    brightness: *frame.get(8).unwrap_or(&0),
                    colorful: *frame.get(9).unwrap_or(&0) != 0,
                };
                state.light_config = new;
                reply[0] = command;
                reply[1] = proto::channel::LIGHT_INFO;
            }
            proto::command::KEYMAP_GET_BUFFER => {
                reply[0] = command;
                // A plausible 5x15 keymap: sequential 0x04.. codes.
                let offset = ((*frame.get(1).unwrap_or(&0) as usize) << 8)
                    | *frame.get(2).unwrap_or(&0) as usize;
                let length = *frame.get(3).unwrap_or(&0) as usize;
                for chunk in 0..length {
                    reply[4 + chunk] = (offset + chunk) as u8;
                }
            }
            _ => {
                // Unsupported command: the board stays silent, and the caller
                // times out. The simulator does the same.
                return Err(TransportError::Timeout {
                    command,
                    timeout_ms: 0,
                });
            }
        }

        Ok(reply)
    }
}

impl MockTransport {
    /// The raw output reports the simulator received, newest last.
    pub fn recorded_reports(&self) -> Vec<Vec<u8>> {
        self.last_reports.lock().iter().cloned().collect()
    }

    fn record(&self, frame: &[u8]) {
        let mut reports = self.last_reports.lock();
        if reports.len() == 8 {
            reports.pop_front();
        }
        reports.push_back(frame.to_vec());
    }
}

impl Transport for MockTransport {
    fn output_report_len(&self) -> u16 {
        self.config.output_report_len
    }

    fn identity(&self) -> Option<crate::transport::DeviceIdentity> {
        self.identity
    }

    fn last_written_report(&self) -> Option<Vec<u8>> {
        self.last_reports.lock().back().cloned()
    }

    fn write_report(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        if frame.len() > self.config.output_report_len as usize {
            return Err(TransportError::Protocol(format!(
                "{} bytes do not fit a {}-byte output report",
                frame.len(),
                self.config.output_report_len
            )));
        }
        let mut state = self.state.lock();
        if !state.connected {
            return Err(TransportError::Disconnected(
                "the simulated board was unplugged".into(),
            ));
        }
        if self.bandlimited(&mut state) {
            drop(state);
            return Err(TransportError::Timeout {
                command: 0x20,
                timeout_ms: 0,
            });
        }
        self.written.fetch_add(1, Ordering::Relaxed);
        drop(state);

        // A batch colour report carries colours inline; apply them so the
        // simulated board reflects what was sent.
        if frame.first() == Some(&0x20) && frame.len() >= 5 {
            let count = frame[4] as usize;
            let mut state = self.state.lock();
            for index in 0..count {
                let base = 5 + index * 3;
                if base + 2 >= frame.len() || index >= state.leds.len() {
                    break;
                }
                state.leds[index] = [frame[base], frame[base + 1], frame[base + 2]];
            }
        }

        self.record(frame);
        Ok(())
    }

    fn exchange(
        &mut self,
        frame: &[u8],
        timeout: Duration,
    ) -> Result<[u8; ATK_FRAME_LENGTH], TransportError> {
        // Latency first, outside the lock.
        let jitter = if self.config.jitter.is_zero() {
            0
        } else {
            let mut rng = Rng(Instant::now().elapsed().as_nanos() as u64
                ^ self
                    .written
                    .load(Ordering::Relaxed)
                    .wrapping_mul(0x9e37_79b9));
            (rng.next_f64() * self.config.jitter.as_micros() as f64) as u64
        };
        std::thread::sleep(self.config.latency + Duration::from_micros(jitter));

        let mut state = self.state.lock();

        if !state.connected {
            return Err(TransportError::Disconnected(
                "the simulated board was unplugged".into(),
            ));
        }

        // Simulated USB bandwidth ceiling.
        if self.bandlimited(&mut state) {
            return Err(TransportError::Timeout {
                command: *frame.first().unwrap_or(&0),
                timeout_ms: timeout.as_millis() as u64,
            });
        }

        // Injected faults, deterministic per call.
        let roll = state.rng.next_f64();
        if roll < self.config.drop_rate {
            return Err(TransportError::Timeout {
                command: *frame.first().unwrap_or(&0),
                timeout_ms: timeout.as_millis() as u64,
            });
        }
        if roll < self.config.drop_rate + self.config.busy_rate {
            return Err(TransportError::Busy);
        }

        let reply = Self::answer(&mut state, &self.config, frame)?;
        state.last_exchange = Some(Instant::now());
        drop(state);

        self.written.fetch_add(1, Ordering::Relaxed);
        self.read.fetch_add(1, Ordering::Relaxed);
        Ok(reply)
    }

    fn describe(&self) -> String {
        format!(
            "simulated FUZZY63 V2 ({} LEDs, {:.2} ms RTT, {:.0}% drop, {}/s cap)",
            self.config.led_count,
            self.config.latency.as_secs_f64() * 1e3,
            self.config.drop_rate * 100.0,
            self.config.reports_per_second
        )
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn reports_written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    fn reports_read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }
}

/// A cheap shared view of a running simulator, for the UI and the tests.
#[derive(Clone)]
pub struct MockHandle {
    state: Arc<Mutex<MockState>>,
    config: MockConfig,
    forced_disconnects: Arc<AtomicU64>,
}

impl MockHandle {
    pub fn led_colors(&self) -> Vec<[u8; 3]> {
        self.state.lock().leds.clone()
    }

    pub fn set_connected(&self, connected: bool) {
        self.state.lock().connected = connected;
        if !connected {
            self.forced_disconnects.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn is_connected(&self) -> bool {
        self.state.lock().connected
    }

    pub fn config(&self) -> &MockConfig {
        &self.config
    }

    pub fn disconnect_count(&self) -> u64 {
        self.forced_disconnects.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atk_protocol as proto;

    fn transport() -> MockTransport {
        MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        })
    }

    #[test]
    fn firmware_read_matches_the_real_layout() {
        let mut mock = transport();
        let reply = mock
            .exchange(&proto::build_get_firmware(), Duration::from_millis(50))
            .unwrap();
        let firmware = proto::decode_firmware(&reply);
        assert_eq!(firmware.text(), "2.10");
    }

    #[test]
    fn travel_limits_round_trip() {
        let mut mock = transport();
        let reply = mock
            .exchange(
                &proto::build_get_travel_limits().unwrap(),
                Duration::from_millis(50),
            )
            .unwrap();
        let limits = proto::decode_travel_limits(&reply);
        assert!((limits.travel_max - 3.2).abs() < 1e-4);
        assert!((limits.travel_step - 0.001).abs() < 1e-6);
    }

    #[test]
    fn key_light_write_is_readable_back() {
        let mut mock = transport();
        let color = proto::Rgb::new(0x12, 0x34, 0x56);
        mock.exchange(
            &proto::build_set_key_light(9, color).unwrap(),
            Duration::from_millis(50),
        )
        .unwrap();
        let reply = mock
            .exchange(
                &proto::build_get_key_light(9).unwrap(),
                Duration::from_millis(50),
            )
            .unwrap();
        let (key, read) = proto::decode_key_light(&reply);
        assert_eq!(key, 9);
        assert_eq!(read, color);
    }

    #[test]
    fn out_of_range_led_is_rejected_like_the_board_does() {
        let mut mock = transport();
        let reply = mock
            .exchange(
                &proto::build_set_key_light(250, proto::Rgb::WHITE).unwrap(),
                Duration::from_millis(50),
            )
            .unwrap();
        assert_ne!(
            reply[2],
            proto::channel::KEY_LIGHT,
            "expected an error marker"
        );
    }

    #[test]
    fn disconnect_is_reported_as_fatal() {
        let mut mock = transport();
        mock.disconnect();
        let error = mock
            .exchange(&proto::build_get_firmware(), Duration::from_millis(20))
            .unwrap_err();
        assert!(error.is_fatal());
    }

    #[test]
    fn reconnect_restores_service() {
        let mut mock = transport();
        mock.disconnect();
        assert!(mock
            .exchange(
                &proto::build_get_protocol_version(),
                Duration::from_millis(20)
            )
            .is_err());
        mock.reconnect();
        assert!(mock
            .exchange(
                &proto::build_get_protocol_version(),
                Duration::from_millis(20)
            )
            .is_ok());
    }

    #[test]
    fn dropped_reports_surface_as_timeouts() {
        let mut mock = MockTransport::with_seed(
            MockConfig {
                latency: Duration::from_micros(10),
                drop_rate: 1.0,
                ..Default::default()
            },
            7,
        );
        let error = mock
            .exchange(&proto::build_get_firmware(), Duration::from_millis(20))
            .unwrap_err();
        assert!(matches!(error, TransportError::Timeout { .. }));
    }

    #[test]
    fn unsupported_commands_time_out_instead_of_inventing_a_reply() {
        let mut mock = transport();
        let error = mock
            .exchange(&[0x7f; 32], Duration::from_millis(20))
            .unwrap_err();
        assert!(matches!(
            error,
            TransportError::Timeout { command: 0x7f, .. }
        ));
    }
}
