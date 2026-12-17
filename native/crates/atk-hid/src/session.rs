//! A keyboard session: policy, rate limiting, retries and statistics wrapped
//! around a [`Transport`].
//!
//! Two decisions here are load-bearing:
//!
//! * **Reads retry, writes do not.** A read that times out can be repeated
//!   harmlessly; a write that times out may or may not have landed, and
//!   repeating it costs a full timeout each time. Instead a failed write is
//!   counted and its LED stays dirty for the next frame, so the next frame
//!   repairs it at no extra latency.
//! * **The rate limiter refuses rather than sleeps.** Sleeping inside the write
//!   path would convert back-pressure into a growing queue; refusing lets the
//!   scheduler drop the frame and keep the pipeline current.

use crate::error::TransportError;
use crate::transport::Transport;
use atk_protocol as proto;
use atk_protocol::SafetyPolicy;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// What the board said about itself, versus what was assumed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionInfo {
    pub product: Option<String>,
    pub manufacturer: Option<String>,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub protocol_version: Option<u16>,
    pub firmware: Option<String>,
    pub firmware_v2: bool,
    /// Transport description, e.g. the HID path.
    pub transport: String,
    /// True when this session talks to the simulator, not to USB.
    pub simulated: bool,
}

/// Everything the board will tell us about itself without changing anything.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AtkStatus {
    pub protocol_version: Option<u16>,
    pub firmware: Option<String>,
    pub travel: Option<proto::TravelLimits>,
    pub dead_zone: Option<proto::DeadZone>,
    pub feature: Option<proto::FeatureBlock>,
    pub report_rate_hz: Option<u32>,
    pub sleep_seconds: Option<u32>,
    pub light: Option<proto::LightConfig>,
    /// Reads that failed. A partially readable board is normal on early firmware.
    pub failed_reads: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionStats {
    pub reports_written: u64,
    pub reports_read: u64,
    pub queries: u64,
    pub write_attempts: u64,
    pub write_failures: u64,
    pub timeouts: u64,
    pub denied: u64,
    pub rate_limited: u64,
    pub reconnects: u64,
}

/// Encode errors are programming errors, not transport failures; fold them into
/// the transport error type so the caller has one error to reason about.
fn protocol_error(error: proto::ProtocolError) -> TransportError {
    TransportError::Protocol(error.to_string())
}

/// Sliding-window limiter shared by every write path.
pub struct RateLimiter {
    max_per_second: u32,
    window: VecDeque<Instant>,
}

impl RateLimiter {
    pub fn new(max_per_second: u32) -> Self {
        Self {
            max_per_second,
            window: VecDeque::with_capacity(max_per_second as usize + 1),
        }
    }

    pub fn set_max(&mut self, max_per_second: u32) {
        self.max_per_second = max_per_second;
    }

    pub fn max_per_second(&self) -> u32 {
        self.max_per_second
    }

    pub fn try_acquire(&mut self, now: Instant) -> bool {
        while let Some(front) = self.window.front() {
            if now.duration_since(*front) >= Duration::from_secs(1) {
                self.window.pop_front();
            } else {
                break;
            }
        }
        if self.window.len() as u32 >= self.max_per_second {
            return false;
        }
        self.window.push_back(now);
        true
    }

    /// How long until the next slot frees up, if the window is full.
    pub fn wait_hint(&self, now: Instant) -> Option<Duration> {
        if (self.window.len() as u32) < self.max_per_second {
            return None;
        }
        self.window
            .front()
            .map(|front| Duration::from_secs(1).saturating_sub(now.duration_since(*front)))
    }
}

/// One open keyboard.
pub struct AtkSession {
    transport: Box<dyn Transport>,
    policy: SafetyPolicy,
    limiter: RateLimiter,
    /// Timeout for a configuration read.
    query_timeout: Duration,
    /// Timeout for one lighting write. Short on purpose: a late LED update is
    /// worthless, so giving up early keeps the frame current.
    write_timeout: Duration,
    info: SessionInfo,
    stats: SessionStats,
}

impl AtkSession {
    pub fn new(transport: Box<dyn Transport>, policy: SafetyPolicy, info: SessionInfo) -> Self {
        let limiter = RateLimiter::new(policy.max_reports_per_second);
        Self {
            transport,
            policy,
            limiter,
            query_timeout: Duration::from_millis(600),
            write_timeout: Duration::from_millis(120),
            info,
            stats: SessionStats::default(),
        }
    }

    pub fn simulated(config: &device_models::DeviceModel) -> Self {
        let mock = crate::mock::MockTransport::new(crate::mock::MockConfig {
            led_count: config.lighting.led_count as usize,
            ..Default::default()
        });
        let info = SessionInfo {
            product: Some(config.display_name.clone()),
            manufacturer: Some("ATK ChromaBridge simulator".into()),
            vendor_id: 0,
            product_id: 0,
            usage_page: proto::ATK_CONFIG_USAGE_PAGE,
            usage: proto::ATK_CONFIG_USAGE,
            protocol_version: None,
            firmware: None,
            firmware_v2: false,
            transport: mock.describe(),
            simulated: true,
        };
        Self::new(Box::new(mock), SafetyPolicy::default(), info)
    }

    #[cfg(windows)]
    pub fn open_real(
        candidate: &crate::win::HidCandidate,
        policy: SafetyPolicy,
    ) -> Result<Self, TransportError> {
        let transport = crate::transport::RealTransport::open(candidate)?;
        let info = SessionInfo {
            product: candidate.product.clone(),
            manufacturer: candidate.manufacturer.clone(),
            vendor_id: candidate.vendor_id,
            product_id: candidate.product_id,
            usage_page: candidate.usage_page,
            usage: candidate.usage,
            protocol_version: None,
            firmware: None,
            firmware_v2: false,
            transport: transport.describe(),
            simulated: false,
        };
        Ok(Self::new(Box::new(transport), policy, info))
    }

    pub fn info(&self) -> &SessionInfo {
        &self.info
    }

    pub fn stats(&self) -> &SessionStats {
        &self.stats
    }

    pub fn policy(&self) -> &SafetyPolicy {
        &self.policy
    }

    pub fn set_policy(&mut self, policy: SafetyPolicy) {
        self.limiter.set_max(policy.max_reports_per_second);
        self.policy = policy;
    }

    pub fn limiter(&mut self) -> &mut RateLimiter {
        &mut self.limiter
    }

    pub fn set_timeouts(&mut self, query: Duration, write: Duration) {
        self.query_timeout = query;
        self.write_timeout = write;
    }

    pub fn transport_description(&self) -> String {
        self.transport.describe()
    }

    /// Raw exchange with the policy applied. Used by the diagnostics CLI, which
    /// must be able to see a refusal rather than have it silently swallowed.
    pub fn exchange(
        &mut self,
        frame: &[u8],
    ) -> Result<[u8; proto::ATK_FRAME_LENGTH], TransportError> {
        self.protect_indicators(frame)?;
        // Reads pass straight through; writes are gated.
        let is_write = matches!(
            frame.first(),
            Some(&proto::command::SET_KEYBOARD_VALUE)
                | Some(&proto::command::LIGHTING_SET_VALUE)
                | Some(&proto::command::TAP_DANCE_WRITE)
        );

        if is_write {
            self.policy
                .check(frame)
                .map_err(|denied| TransportError::Refused(denied.to_string()))?;
            if !self.limiter.try_acquire(Instant::now()) {
                self.stats.rate_limited += 1;
                return Err(TransportError::Busy);
            }
            self.stats.write_attempts += 1;
        } else {
            self.stats.queries += 1;
        }

        match self.transport.exchange(frame, self.query_timeout) {
            Ok(reply) => {
                self.stats.reports_written = self.transport.reports_written();
                self.stats.reports_read = self.transport.reports_read();
                Ok(reply)
            }
            Err(error) => {
                self.stats.reports_written = self.transport.reports_written();
                self.stats.reports_read = self.transport.reports_read();
                if matches!(error, TransportError::Timeout { .. }) {
                    self.stats.timeouts += 1;
                }
                if is_write {
                    self.stats.write_failures += 1;
                }
                Err(error)
            }
        }
    }

    // Velota HUB uses 0x4B for persistent Caps Lock / Windows lock
    // indicators. A logical lamp index must never address that channel.
    fn protect_indicators(&self, frame: &[u8]) -> Result<(), TransportError> {
        if self.real_velota()
            && frame.starts_with(&[proto::command::SET_KEYBOARD_VALUE, proto::ATK_CUSTOM_ID, proto::channel::KEY_LIGHT])
        {
            return Err(TransportError::Refused(
                "FUZZY63 V2: 0x4B controls lock indicators, not pixels".into(),
            ));
        }
        Ok(())
    }

    fn real_velota(&self) -> bool {
        !self.info.simulated && (self.info.vendor_id, self.info.product_id) == (0x373b,0x12a6)
    }

    /// Exchange a lighting write with the short write timeout and no retry.
    pub fn write(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.protect_indicators(frame)?;
        self.policy
            .check(frame)
            .map_err(|denied| TransportError::Refused(denied.to_string()))?;
        if !self.limiter.try_acquire(Instant::now()) {
            self.stats.rate_limited += 1;
            return Err(TransportError::Busy);
        }
        self.stats.write_attempts += 1;
        let result = self.transport.exchange(frame, self.write_timeout);
        self.stats.reports_written = self.transport.reports_written();
        self.stats.reports_read = self.transport.reports_read();
        if result.is_err() {
            self.stats.write_failures += 1;
        }
        result.map(|_| ())
    }

    // -----------------------------------------------------------------------
    // reads
    // -----------------------------------------------------------------------

    /// Read one value, swallowing failure. A board that answers most reads but
    /// not all is the normal state of the world; the status type records which.
    fn read_or_note<T>(
        &mut self,
        frame: Result<proto::Frame, proto::ProtocolError>,
        label: &'static str,
        decode: impl Fn(&[u8]) -> T,
        failed: &mut Vec<String>,
    ) -> Option<T> {
        match frame {
            Ok(frame) => match self.exchange(&frame) {
                Ok(reply) => Some(decode(&reply)),
                Err(error) => {
                    failed.push(format!("{label}: {error}"));
                    None
                }
            },
            Err(error) => {
                failed.push(format!("{label}: {error}"));
                None
            }
        }
    }

    /// Fill in protocol version and firmware, which every later decision depends on.
    pub fn identify(&mut self) -> Result<(), TransportError> {
        let reply = self.exchange(&proto::build_get_protocol_version())?;
        let protocol = proto::decode_protocol_version(&reply);
        self.info.protocol_version = Some(protocol);

        let reply = self.exchange(&proto::build_get_firmware())?;
        let firmware = proto::decode_firmware(&reply);
        self.info.firmware = Some(firmware.text());
        self.info.firmware_v2 = firmware.is_v2_or_later();
        Ok(())
    }

    /// Read everything that can be read without changing anything.
    pub fn read_status(&mut self) -> AtkStatus {
        let mut failed = Vec::new();
        let mut status = AtkStatus {
            protocol_version: self.info.protocol_version,
            firmware: self.info.firmware.clone(),
            ..Default::default()
        };

        status.travel = self.read_or_note(
            proto::build_get_travel_limits(),
            "travel limits",
            proto::decode_travel_limits,
            &mut failed,
        );
        // A board that answers the travel channel with zeros means "unknown",
        // not "a zero travel range".
        if let Some(travel) = status.travel {
            if travel.travel_max <= 0.0 {
                status.travel = None;
                failed.push("travel limits: the board answered all zeros".into());
            }
        }

        status.dead_zone = self.read_or_note(
            proto::build_get_dead_zone(),
            "dead band",
            proto::decode_dead_zone,
            &mut failed,
        );
        status.feature = self.read_or_note(
            proto::build_get_feature(),
            "feature block",
            proto::decode_feature,
            &mut failed,
        );
        status.report_rate_hz = self
            .read_or_note(
                proto::build_get_report_rate(),
                "polling rate",
                proto::decode_report_rate,
                &mut failed,
            )
            .flatten();
        status.sleep_seconds = self.read_or_note(
            proto::build_get_sleep(),
            "light-off timer",
            proto::decode_sleep_seconds,
            &mut failed,
        );
        status.light = self.read_or_note(
            proto::build_get_light_config(),
            "lighting block",
            proto::decode_light_config,
            &mut failed,
        );
        status.failed_reads = failed;
        status
    }

    pub fn read_key_light(&mut self, key: u8) -> Result<proto::Rgb, TransportError> {
        let reply = self.exchange(&proto::build_get_key_light(key).map_err(protocol_error)?)?;
        Ok(proto::decode_key_light(&reply).1)
    }

    pub fn read_keymap(&mut self, rows: u8, cols: u8) -> Result<Vec<u16>, TransportError> {
        let mut bytes = Vec::with_capacity(rows as usize * cols as usize * 2);
        for (offset, length) in proto::keymap_chunks(rows, cols) {
            let reply = self.exchange(
                &proto::build_get_keymap_chunk(offset, length).map_err(protocol_error)?,
            )?;
            bytes.extend_from_slice(&proto::decode_keymap_chunk(&reply, length));
        }
        Ok(proto::decode_keymap(&bytes, rows, cols))
    }

    // -----------------------------------------------------------------------
    // writes the bridge actually performs
    // -----------------------------------------------------------------------

    /// Write one LED. This is the only per-LED primitive the protocol has.
    /// The last raw output report, when the transport keeps one.
    pub fn last_written_report(&self) -> Option<Vec<u8>> {
        self.transport.last_written_report()
    }

    /// Endpoint output report size, as the transport sees it.
    pub fn output_report_len(&self) -> u16 {
        self.transport.output_report_len()
    }

    /// Re-verify, immediately before a real write, that the open handle still
    /// points at the device this session was opened for, and that the endpoint
    /// can carry a protocol frame.
    ///
    /// Fail closed: a transport that cannot report its identity is refused, not
    /// trusted. The simulator has nothing to verify and passes; a real session
    /// whose handle now reports a different VID/PID/usage is an error, and the
    /// caller must stop rather than fall back to anything.
    pub fn verify_target(&self) -> Result<(), TransportError> {
        if self.info.simulated {
            return Ok(());
        }
        let Some(identity) = self.transport.identity() else {
            return Err(TransportError::Protocol(
                "cannot re-verify device identity on this handle; refusing to write".into(),
            ));
        };
        if identity.vendor_id != self.info.vendor_id || identity.product_id != self.info.product_id
        {
            return Err(TransportError::Protocol(format!(
                "device identity changed: handle reports {:04x}:{:04x}, session opened {:04x}:{:04x}; refusing to write",
                identity.vendor_id, identity.product_id, self.info.vendor_id, self.info.product_id
            )));
        }
        if identity.usage_page != self.info.usage_page || identity.usage != self.info.usage {
            return Err(TransportError::Protocol(format!(
                "collection changed: handle reports usage {:04x}:{:04x}, session opened {:04x}:{:04x}; refusing to write",
                identity.usage_page, identity.usage, self.info.usage_page, self.info.usage
            )));
        }
        if (identity.output_report_len as usize) < proto::ATK_FRAME_LENGTH {
            return Err(TransportError::Protocol(format!(
                "endpoint output report is {} bytes, too small for a {}-byte protocol frame; refusing to write",
                identity.output_report_len,
                proto::ATK_FRAME_LENGTH
            )));
        }
        Ok(())
    }

    /// Is this session still attached to a live device?
    ///
    /// Used after a system resume, when the HID handle may have survived the
    /// sleep in name only. Two independent checks are made: the open handle
    /// must still report the identity it was opened with, and the device must
    /// answer a cheap read-only protocol query. A timeout, a stale handle or a
    /// vanished endpoint all count as "not usable" so the caller can drop the
    /// session and re-discover instead of writing into a dead handle.
    ///
    /// This does not change any state on the board and does not open the write
    /// gate; it only answers whether the session can still be used.
    pub fn check_alive(&mut self) -> Result<(), TransportError> {
        self.verify_target()?;
        let reply = self.exchange(&proto::build_get_protocol_version())?;
        // The transport already matched the reply to the request; decoding the
        // version proves the reply was long enough to be a real answer.
        let _ = proto::decode_protocol_version(&reply);
        Ok(())
    }

    /// Send one batch colour report () with no reply expected.
    ///
    /// Rejects a frame the endpoint cannot carry *before* the write, so a bad
    /// configuration shows up as a clear error instead of a HID write failure on
    /// every frame.
    pub fn write_color_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        let limit = self.transport.output_report_len() as usize;
        if self.real_velota() {
            self.verify_target()?;
            if limit != 385 || !proto::velota::valid_stream_report(report) {
                return Err(TransportError::Refused("invalid Velota RGB stream report".into()));
            }
            if !self.limiter.try_acquire(Instant::now()) {
                return Err(TransportError::Busy);
            }
        }
        if report.len() > limit {
            return Err(TransportError::Protocol(format!(
                "a {}-byte colour report does not fit the {}-byte endpoint",
                report.len(),
                limit
            )));
        }
        self.transport.write_report(report)
    }

    /// Pipelined variant of [`Self::write_color_report`]: hands every report to
    /// the transport before waiting for the first completion.
    ///
    /// Same validation and rate limit as the single-report path — every report
    /// must be a valid Velota stream report on the real board, and one rate
    /// slot is taken per report *before* anything is submitted, so a batch is
    /// either accepted whole or refused without a partial write. No reply is
    /// awaited and the bytes are exactly the ones the caller would have passed
    /// one at a time; this only changes when the caller waits.
    ///
    /// Returns per-report outcomes rather than a single error so a diagnostic
    /// can tell "the driver refused the second outstanding write" from "the
    /// first one completed".
    pub fn write_color_reports_pipelined(
        &mut self,
        reports: &[Vec<u8>],
    ) -> Result<crate::transport::BatchWriteOutcome, TransportError> {
        let limit = self.transport.output_report_len() as usize;
        if self.real_velota() {
            self.verify_target()?;
            if limit != 385
                || reports
                    .iter()
                    .any(|report| !proto::velota::valid_stream_report(report))
            {
                return Err(TransportError::Refused(
                    "invalid Velota RGB stream report".into(),
                ));
            }
            for _ in reports {
                if !self.limiter.try_acquire(Instant::now()) {
                    self.stats.rate_limited += 1;
                    return Err(TransportError::Busy);
                }
            }
        }
        if let Some(report) = reports.iter().find(|report| report.len() > limit) {
            return Err(TransportError::Protocol(format!(
                "a {}-byte colour report does not fit the {}-byte endpoint",
                report.len(),
                limit
            )));
        }
        Ok(self.transport.write_reports(reports, self.write_timeout))
    }

    pub fn write_led(&mut self, key: u8, color: proto::Rgb) -> Result<(), TransportError> {
        self.write(&proto::build_set_key_light(key, color).map_err(protocol_error)?)
    }

    /// Write a whole board as individual LED reports, spending at most
    /// `budget` reports. Returns how many were sent and which LEDs are still
    /// dirty because the budget ran out.
    pub fn write_leds(
        &mut self,
        leds: &[(u16, proto::Rgb)],
        budget: usize,
    ) -> (usize, Vec<(u16, proto::Rgb)>) {
        let mut sent = 0usize;
        let mut remainder = Vec::new();
        for (index, (led, color)) in leds.iter().enumerate() {
            if sent >= budget {
                remainder.extend_from_slice(&leds[index..]);
                break;
            }
            match self.write_led(*led as u8, *color) {
                Ok(()) => sent += 1,
                // A refusal or a timeout does not stop the frame: the next
                // frame will carry the same colour again because the diff
                // encoder only advances on success (see bridge-core).
                Err(error) => {
                    tracing::debug!(led, %error, "LED write failed");
                    remainder.push((*led, *color));
                    if error.is_fatal() {
                        remainder.extend_from_slice(&leds[index + 1..]);
                        break;
                    }
                }
            }
        }
        (sent, remainder)
    }

    pub fn write_light_config(
        &mut self,
        config: &proto::LightConfig,
    ) -> Result<(), TransportError> {
        self.write(&proto::build_set_light_config(config).map_err(protocol_error)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockConfig, MockTransport};
    use device_models::{DeviceModel, BUILTIN_FUZZY63_V2};

    fn model() -> DeviceModel {
        DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap()
    }

    fn session() -> AtkSession {
        AtkSession::simulated(&model())
    }

    #[test]
    fn identify_reads_protocol_and_firmware() {
        let mut session = session();
        session.identify().unwrap();
        assert_eq!(session.info().protocol_version, Some(9));
        assert_eq!(session.info().firmware.as_deref(), Some("2.10"));
        assert!(session.info().firmware_v2);
    }

    #[test]
    fn status_reports_partial_reads_instead_of_failing() {
        let mut session = session();
        session.identify().unwrap();
        let status = session.read_status();
        assert!(status.travel.is_some());
        assert!(status.dead_zone.is_some());
        assert_eq!(status.report_rate_hz, Some(8000));
        assert_eq!(status.sleep_seconds, Some(proto::SLEEP_NEVER));
    }

    #[test]
    fn a_magnet_write_is_refused_before_reaching_the_wire() {
        let mut session = session();
        let before = session.stats().reports_written;
        let error = session
            .exchange(&proto::build_set_key_travel(1, 1, 1.0).unwrap())
            .unwrap_err();
        assert!(matches!(error, TransportError::Refused(_)));
        assert_eq!(session.stats().reports_written, before);
        assert_eq!(
            session.stats().denied,
            0,
            "denial is reported to the caller, not counted here"
        );
    }

    #[test]
    fn led_writes_respect_the_budget() {
        let mut session = session();
        let leds: Vec<(u16, proto::Rgb)> = (0..50).map(|i| (i, proto::Rgb::new(1, 2, 3))).collect();
        let (sent, remainder) = session.write_leds(&leds, 10);
        assert_eq!(sent, 10);
        assert_eq!(remainder.len(), 40);
        assert_eq!(remainder[0].0, 10);
    }

    #[test]
    fn rate_limiter_refuses_instead_of_blocking() {
        let now = Instant::now();
        let mut limiter = RateLimiter::new(2);
        assert!(limiter.try_acquire(now));
        assert!(limiter.try_acquire(now));
        assert!(!limiter.try_acquire(now));
        assert!(limiter.wait_hint(now).is_some());
        assert!(limiter.try_acquire(now + Duration::from_millis(1001)));
    }

    #[test]
    fn write_failure_stays_dirty_for_the_next_frame() {
        let mut session = AtkSession::new(
            Box::new(MockTransport::new(MockConfig {
                latency: Duration::from_micros(10),
                drop_rate: 1.0,
                ..Default::default()
            })),
            SafetyPolicy::default(),
            SessionInfo::default(),
        );
        let (sent, remainder) = session.write_leds(&[(0, proto::Rgb::WHITE)], 1);
        assert_eq!(sent, 0);
        assert_eq!(remainder.len(), 1);
    }

    // -----------------------------------------------------------------------
    // pre-write identity re-verification (require-real support)
    // -----------------------------------------------------------------------

    use crate::transport::DeviceIdentity;

    const REAL_VID: u16 = 0x373b;
    const REAL_PID: u16 = 0x12a6;

    fn real_info() -> SessionInfo {
        SessionInfo {
            vendor_id: REAL_VID,
            product_id: REAL_PID,
            usage_page: 0xff60,
            usage: 0x0061,
            simulated: false,
            ..Default::default()
        }
    }

    fn matching_identity() -> DeviceIdentity {
        DeviceIdentity {
            vendor_id: REAL_VID,
            product_id: REAL_PID,
            usage_page: 0xff60,
            usage: 0x0061,
            output_report_len: 385,
        }
    }

    fn mock_with_identity(identity: Option<DeviceIdentity>) -> MockTransport {
        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        if let Some(identity) = identity {
            mock.set_identity(identity);
        }
        mock
    }

    #[test]
    fn fuzzy_indicators_are_not_per_pixel_leds() {
        let mut s = AtkSession::new(
            Box::new(mock_with_identity(Some(matching_identity()))),
            SafetyPolicy::default(), real_info(),
        );
        for slot in [0,1,2,28,62] {
            let packet = proto::build_set_key_light(slot, proto::Rgb::WHITE).unwrap();
            assert!(matches!(s.write_led(slot, proto::Rgb::WHITE), Err(TransportError::Refused(_))));
            assert!(matches!(s.exchange(&packet), Err(TransportError::Refused(_))));
        }
        assert_eq!(s.stats().reports_written,0);
    }

    #[test]
    fn verify_target_accepts_a_matching_live_identity() {
        let session = AtkSession::new(
            Box::new(mock_with_identity(Some(matching_identity()))),
            SafetyPolicy::default(),
            real_info(),
        );
        assert!(session.verify_target().is_ok());
    }

    #[test]
    fn verify_target_rejects_a_changed_vid_pid() {
        let mut identity = matching_identity();
        identity.product_id = 0x9999;
        let session = AtkSession::new(
            Box::new(mock_with_identity(Some(identity))),
            SafetyPolicy::default(),
            real_info(),
        );
        let error = session.verify_target().unwrap_err();
        assert!(matches!(error, TransportError::Protocol(_)));
        assert!(error.to_string().contains("identity changed"), "{error}");
    }

    #[test]
    fn verify_target_rejects_a_changed_collection() {
        let mut identity = matching_identity();
        identity.usage_page = 0x0001;
        identity.usage = 0x0006;
        let session = AtkSession::new(
            Box::new(mock_with_identity(Some(identity))),
            SafetyPolicy::default(),
            real_info(),
        );
        assert!(session.verify_target().is_err());
    }

    #[test]
    fn verify_target_rejects_an_endpoint_that_cannot_carry_a_frame() {
        let mut identity = matching_identity();
        identity.output_report_len = 8;
        let session = AtkSession::new(
            Box::new(mock_with_identity(Some(identity))),
            SafetyPolicy::default(),
            real_info(),
        );
        assert!(session.verify_target().is_err());
    }

    #[test]
    fn verify_target_fails_closed_when_identity_is_unavailable() {
        // A real session whose transport cannot prove its identity must be
        // refused, not trusted.
        let session = AtkSession::new(
            Box::new(mock_with_identity(None)),
            SafetyPolicy::default(),
            real_info(),
        );
        assert!(session.verify_target().is_err());
    }

    #[test]
    fn verify_target_passes_for_the_simulator() {
        let session = session();
        assert!(session.info().simulated);
        assert!(session.verify_target().is_ok());
    }

    #[test]
    fn check_alive_accepts_a_live_session_and_rejects_a_dead_handle() {
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        let handle = mock.handle();
        let mut session = AtkSession::new(
            Box::new(mock),
            SafetyPolicy::default(),
            SessionInfo {
                simulated: true,
                ..Default::default()
            },
        );
        assert!(session.check_alive().is_ok());

        // The handle died while the process slept: the same session must now
        // report itself unusable rather than keep answering.
        handle.set_connected(false);
        let error = session.check_alive().unwrap_err();
        assert!(matches!(error, TransportError::Disconnected(_)));
        assert!(error.is_device_gone());
    }

    #[test]
    fn check_alive_rejects_a_handle_whose_identity_is_gone() {
        let mut session = AtkSession::new(
            Box::new(mock_with_identity(None)),
            SafetyPolicy::default(),
            real_info(),
        );
        // A real session that cannot prove its identity is already refused by
        // verify_target; check_alive must not turn that into a pass.
        assert!(session.check_alive().is_err());
    }

    // -----------------------------------------------------------------------
    // mid-run disconnect stops output; nothing switches to a simulator
    // -----------------------------------------------------------------------

    /// A transport that pulls the plug after `k` successful exchanges, so a
    /// test can watch a multi-LED write stop mid-frame.
    struct DisconnectAfter {
        inner: MockTransport,
        handle: crate::mock::MockHandle,
        remaining: usize,
    }

    impl Transport for DisconnectAfter {
        fn exchange(
            &mut self,
            frame: &[u8],
            timeout: Duration,
        ) -> Result<[u8; proto::ATK_FRAME_LENGTH], TransportError> {
            if self.remaining == 0 {
                self.handle.set_connected(false);
            }
            let result = self.inner.exchange(frame, timeout);
            if result.is_ok() {
                self.remaining = self.remaining.saturating_sub(1);
            }
            result
        }

        fn describe(&self) -> String {
            self.inner.describe()
        }

        fn reports_written(&self) -> u64 {
            self.inner.reports_written()
        }

        fn reports_read(&self) -> u64 {
            self.inner.reports_read()
        }
    }

    #[test]
    fn a_mid_frame_disconnect_stops_writes_and_keeps_the_rest_dirty() {
        let mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            jitter: Duration::ZERO,
            ..Default::default()
        });
        let handle = mock.handle();
        let transport = DisconnectAfter {
            inner: mock,
            handle: handle.clone(),
            remaining: 3,
        };
        let mut session = AtkSession::new(
            Box::new(transport),
            SafetyPolicy::default(),
            SessionInfo::default(),
        );
        let leds: Vec<(u16, proto::Rgb)> = (0..10).map(|i| (i, proto::Rgb::WHITE)).collect();
        let (sent, remainder) = session.write_leds(&leds, 100);
        assert_eq!(sent, 3, "exactly the writes before the unplug may land");
        assert_eq!(remainder.len(), 7);
        assert_eq!(remainder[0].0, 3);
        assert!(!handle.is_connected());
        // The session is still the same session: no silent backend swap.
        assert!(!session.info().simulated);
        let written_after = session.stats().reports_written;
        let (sent2, _) = session.write_leds(&leds, 100);
        assert_eq!(sent2, 0, "a disconnected handle must not keep writing");
        assert_eq!(session.stats().reports_written, written_after);
    }
}
