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
