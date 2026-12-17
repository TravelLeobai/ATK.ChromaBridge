//! The transport contract, its real Windows implementation and its simulator.
//!
//! A transport is deliberately dumb: it moves one 32-byte report and returns
//! one 32-byte reply. Request matching, retries, rate limiting and policy all
//! live in [`crate::session`], so the simulator exercises exactly the same
//! upper layers as the hardware does.

use crate::error::TransportError;
use atk_protocol::{reply_matches, ATK_FRAME_LENGTH};
use std::time::{Duration, Instant};

/// What an *open* handle says about the device behind it, re-read live rather
/// than copied from enumeration. A write path compares this against the
/// identity the session was opened with, so a handle that now points at a
/// different device (re-enumeration, a swapped board) is caught before the
/// frame goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeviceIdentity {
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub output_report_len: u16,
}

/// Result of writing a batch of output reports.
///
/// `submit_us` exists to tell the two costs apart: for an overlapped transport
/// it is the time spent issuing the `WriteFile` calls before waiting for any
/// completion; `total_us` is submission plus waiting. A sequential transport
/// cannot separate them and reports `None`.
#[derive(Debug)]
pub struct BatchWriteOutcome {
    /// One outcome per report, in the order the reports were given.
    pub outcomes: Vec<Result<(), TransportError>>,
    /// Microseconds spent submitting, before the first wait. `None` when the
    /// transport writes and waits one report at a time.
    pub submit_us: Option<u64>,
    /// Microseconds from the first submission to the last outcome (or the
    /// batch deadline).
    pub total_us: u64,
}

impl BatchWriteOutcome {
    /// How many reports failed, at either submission or completion.
    pub fn failures(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.is_err())
            .count()
    }
}

/// One request/response channel to a keyboard.
pub trait Transport: Send {
    /// Send one report and wait for its matching reply.
    fn exchange(
        &mut self,
        frame: &[u8],
        timeout: Duration,
    ) -> Result<[u8; ATK_FRAME_LENGTH], TransportError>;

    /// Short description for logs and the UI.
    fn describe(&self) -> String;

    /// True when no USB traffic leaves the process.
    fn is_simulated(&self) -> bool {
        false
    }

    /// The identity of the device behind the *open* handle, re-read live.
    ///
    /// `None` means this transport cannot prove what it is attached to. A real
    /// write path must treat that as a refusal (fail closed), never as a pass.
    /// The simulator returns `None` by default; a test may attach an identity
    /// with [`crate::mock::MockTransport::set_identity`] to exercise the check.
    fn identity(&self) -> Option<DeviceIdentity> {
        None
    }

    /// Reports written so far, for the diagnostics counters.
    fn reports_written(&self) -> u64 {
        0
    }

    /// Reports read so far.
    fn reports_read(&self) -> u64 {
        0
    }

    /// How many bytes one output report may carry.
    ///
    /// The batch colour path needs this: a 384-byte frame is one report only if
    /// the endpoint declares at least that. Sending it to a 32-byte endpoint is
    /// rejected by the HID stack, so the size has to be knowable before the
    /// write, not discovered from the failure.
    fn output_report_len(&self) -> u16 {
        ATK_FRAME_LENGTH as u16
    }

    /// The last raw output report this transport wrote, for diagnostics and
    /// tests.  when the transport does not keep them.
    fn last_written_report(&self) -> Option<Vec<u8>> {
        None
    }

    /// Write one output report that expects no protocol reply.
    ///
    /// Separate from [] because the batch colour command is
    /// write-only: waiting for a reply would halve the achievable frame rate for
    /// no information.
    fn write_report(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
        Err(TransportError::Protocol(
            "this transport cannot write a raw output report".into(),
        ))
    }

    /// Write several output reports as one batch.
    ///
    /// The default is the write-and-wait loop the single-report path already
    /// performs, so simulators and transports without overlapped I/O keep the
    /// established semantics. A transport with overlapped I/O overrides this to
    /// issue every submission before waiting for the first completion. Either
    /// way the same bytes go out in the same order; nothing about the protocol
    /// changes.
    fn write_reports(&mut self, reports: &[Vec<u8>], _timeout: Duration) -> BatchWriteOutcome {
        let started = Instant::now();
        let outcomes = reports.iter().map(|report| self.write_report(report)).collect();
        BatchWriteOutcome {
            outcomes,
            submit_us: None,
            total_us: started.elapsed().as_micros() as u64,
        }
    }
}

// ---------------------------------------------------------------------------
// real device
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub use real::RealTransport;

#[cfg(windows)]
mod real {
    use super::*;
    use crate::win::HidDevice;

    pub struct RealTransport {
        device: HidDevice,
        /// True when the collection uses a one-byte report id prefix.
        report_id_prefix: bool,
        /// The id that prefix byte carries. Measured with HidP_GetValueCaps on a
        /// FUZZY63 V2 (MI_01, FF60:0061), decoded against hidpi.h: ReportID=0
        /// (unnumbered collection), BitSize=8, ReportCount=384. Windows still
        /// reserves the leading id byte, so the buffer is [0x00][384 payload].
        report_id: u8,
        path: String,
    }

    impl RealTransport {
        pub fn open(candidate: &crate::win::HidCandidate) -> Result<Self, TransportError> {
            let device = HidDevice::open(candidate)?;
            // Windows HID requires the write buffer to be exactly
            // OutputReportByteLength bytes. When the endpoint is larger than a
            // bare protocol frame (FUZZY63 V2: 385 = id byte + 384 payload), the
            // frame rides zero-padded after the report-id byte.
            let report_id_prefix = device.output_report_len() > ATK_FRAME_LENGTH as u16;
            Ok(Self {
                device,
                report_id_prefix,
                report_id: 0,
                path: candidate.path.clone(),
            })
        }

        fn normalize_input(&self, report: &[u8]) -> [u8; ATK_FRAME_LENGTH] {
            let mut out = [0u8; ATK_FRAME_LENGTH];
            let in_len = self.device.input_report_len() as usize;
            // Windows delivers [report id][payload]. Strip the id byte for a
            // 33-byte report, and also for a larger endpoint (FUZZY63 V2: 385)
            // whose payload still starts right after the id byte.
            let source = if report.len() == ATK_FRAME_LENGTH + 1 {
                &report[1..]
            } else if in_len > ATK_FRAME_LENGTH && report.len() == in_len {
                &report[1..]
            } else {
                report
            };
            let take = source.len().min(ATK_FRAME_LENGTH);
            out[..take].copy_from_slice(&source[..take]);
            out
        }

        /// Build the exact-length output buffer Windows HID requires:
        /// [report id][payload zero-padded to OutputReportByteLength].
        fn pad_output(&self, payload: &[u8]) -> Vec<u8> {
            let out_len = self.device.output_report_len() as usize;
            if self.report_id_prefix {
                let mut buf = vec![0u8; out_len.max(payload.len() + 1)];
                buf[0] = self.report_id;
                let take = payload.len().min(buf.len() - 1);
                buf[1..1 + take].copy_from_slice(&payload[..take]);
                buf
            } else {
                let mut buf = vec![0u8; out_len.max(payload.len())];
                let take = payload.len().min(buf.len());
                buf[..take].copy_from_slice(&payload[..take]);
                buf
            }
        }
    }

    impl Transport for RealTransport {
        fn output_report_len(&self) -> u16 {
            self.device.output_report_len()
        }

        fn identity(&self) -> Option<DeviceIdentity> {
            // Re-read VID/PID and collection caps from the open handle, not
            // from the enumeration snapshot: this is the pre-write identity
            // check. Any failure yields None, which the session treats as a
            // refusal to write.
            let (vendor_id, product_id, _version) = self.device.attributes().ok()?;
            let caps = self.device.live_caps()?;
            Some(DeviceIdentity {
                vendor_id,
                product_id,
                usage_page: caps.usage_page,
                usage: caps.usage,
                output_report_len: caps.output_len,
            })
        }

        fn write_report(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            // A colour report is fire-and-forget; a generous timeout only covers
            // the kernel queueing it, not the device acknowledging it. The frame
            // arrives without the report-id byte; pad it to the endpoint length.
            let buf = self.pad_output(frame);
            self.device.write_report(&buf, Duration::from_millis(250))
        }

        fn write_reports(
            &mut self,
            reports: &[Vec<u8>],
            timeout: Duration,
        ) -> BatchWriteOutcome {
            // Pad first, then hand the whole batch to the overlapped writer:
            // every WriteFile is issued before the first completion is waited
            // for, which is the whole point of this override over the default
            // sequential loop.
            let padded: Vec<Vec<u8>> = reports
                .iter()
                .map(|report| self.pad_output(report))
                .collect();
            self.device.write_reports_pipelined(&padded, timeout)
        }

        fn exchange(
            &mut self,
            frame: &[u8],
            timeout: Duration,
        ) -> Result<[u8; ATK_FRAME_LENGTH], TransportError> {
            let mut payload = [0u8; ATK_FRAME_LENGTH];
            let take = frame.len().min(ATK_FRAME_LENGTH);
            payload[..take].copy_from_slice(&frame[..take]);

            // Anything already queued belongs to a previous exchange.
            self.device.drain();

            // Windows HID requires the buffer to be exactly OutputReportByteLength
            // bytes; a 32-byte protocol frame rides zero-padded inside the
            // FUZZY63 V2's 385-byte report. Sending only 33 bytes fails with
            // ERROR_INVALID_PARAMETER (measured 2026-12-15).
            let buf = self.pad_output(&payload);
            self.device.write_report(&buf, timeout)?;

            let deadline = Instant::now() + timeout;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(TransportError::Timeout {
                        command: *frame.first().unwrap_or(&0),
                        timeout_ms: timeout.as_millis() as u64,
                    });
                }
                let report = self.device.read_report(remaining)?;
                if std::env::var_os("ATK_DEBUG_WRITE").is_some() {
                    let head: Vec<String> =
                        report.iter().take(8).map(|b| format!("{b:02X}")).collect();
                    eprintln!("read_report len={} head=[{}]", report.len(), head.join(" "));
                }
                let reply = self.normalize_input(&report);
                if reply_matches(frame, &reply) {
                    return Ok(reply);
                }
                // A stale or unrelated report: keep waiting for ours.
            }
        }

        fn describe(&self) -> String {
            format!(
                "HID {} (in {} bytes, out {} bytes)",
                self.path,
                self.device.input_report_len(),
                self.device.output_report_len()
            )
        }

        fn reports_written(&self) -> u64 {
            self.device.reports_written
        }

        fn reports_read(&self) -> u64 {
            self.device.reports_read
        }
    }
}

/// A transport that is not attached to anything. Used when the UI has selected
/// "no device" and when a real handle has gone away.
pub struct NullTransport {
    pub reason: String,
}

impl Transport for NullTransport {
    fn exchange(
        &mut self,
        _frame: &[u8],
        _timeout: Duration,
    ) -> Result<[u8; ATK_FRAME_LENGTH], TransportError> {
        Err(TransportError::Disconnected(self.reason.clone()))
    }

    fn describe(&self) -> String {
        format!("none ({})", self.reason)
    }

    fn is_simulated(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockConfig, MockTransport};
    use atk_protocol::rgb_stream::{ColorFrame, VENDOR_REPORT_BYTES};

    fn stream_report(colour: [u8; 3]) -> Vec<u8> {
        ColorFrame::stream(vec![colour; 125])
            .encode(VENDOR_REPORT_BYTES)
            .unwrap()
    }

    #[test]
    fn default_batch_writes_every_report_in_order() {
        let mut transport = MockTransport::new(MockConfig::default());
        let first = stream_report([1, 2, 3]);
        let second = stream_report([4, 5, 6]);

        let outcome =
            transport.write_reports(&[first.clone(), second.clone()], Duration::from_millis(50));

        assert_eq!(outcome.outcomes.len(), 2);
        assert!(outcome.outcomes.iter().all(|outcome| outcome.is_ok()));
        assert_eq!(outcome.failures(), 0);
        // The sequential fallback cannot separate submission from waiting, so
        // it says so rather than reporting a fabricated submit time.
        assert!(outcome.submit_us.is_none());
        assert_eq!(transport.reports_written(), 2);
        assert_eq!(transport.last_written_report(), Some(second));
    }

    #[test]
    fn default_batch_keeps_a_failure_local_to_the_bad_report() {
        let mut transport = MockTransport::new(MockConfig::default());
        let good = stream_report([7, 8, 9]);
        let bad = vec![0u8; VENDOR_REPORT_BYTES + 1];

        let outcome = transport.write_reports(&[good, bad], Duration::from_millis(50));

        assert_eq!(outcome.outcomes.len(), 2);
        assert!(outcome.outcomes[0].is_ok());
        assert!(matches!(
            outcome.outcomes[1],
            Err(TransportError::Protocol(_))
        ));
        assert_eq!(outcome.failures(), 1);
        assert_eq!(transport.reports_written(), 1);
    }
}
