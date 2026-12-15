//! The transport contract, its real Windows implementation and its simulator.
//!
//! A transport is deliberately dumb: it moves one 32-byte report and returns
//! one 32-byte reply. Request matching, retries, rate limiting and policy all
//! live in [`crate::session`], so the simulator exercises exactly the same
//! upper layers as the hardware does.

use crate::error::TransportError;
use atk_protocol::{reply_matches, ATK_FRAME_LENGTH};
use std::time::{Duration, Instant};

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
        /// FUZZY63 V2 (MI_01, FF60:0061): both the input and output reports use
        /// id 1. Zero is not a valid id for this collection: sending 0 is what
        /// made WriteFile fail with ERROR_INVALID_PARAMETER.
        report_id: u8,
        path: String,
    }

    impl RealTransport {
        pub fn open(candidate: &crate::win::HidCandidate) -> Result<Self, TransportError> {
            let device = HidDevice::open(candidate)?;
            // A 32-byte collection reports OutputReportByteLength 32 and takes
            // the frame verbatim. A 33-byte one prefixes the report id.
            let report_id_prefix = device.output_report_len() > ATK_FRAME_LENGTH as u16;
            Ok(Self {
                device,
                report_id_prefix,
                report_id: 0,
                path: candidate.path.clone(),
            })
        }

        fn normalize_input(report: &[u8]) -> [u8; ATK_FRAME_LENGTH] {
            let mut out = [0u8; ATK_FRAME_LENGTH];
            let source = if report.len() == ATK_FRAME_LENGTH + 1 {
                &report[1..]
            } else {
                report
            };
            let take = source.len().min(ATK_FRAME_LENGTH);
            out[..take].copy_from_slice(&source[..take]);
            out
        }
    }

    impl Transport for RealTransport {
        fn output_report_len(&self) -> u16 {
            self.device.output_report_len()
        }

        fn write_report(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            // A colour report is fire-and-forget; a generous timeout only covers
            // the kernel queueing it, not the device acknowledging it.
            self.device.write_report(frame, Duration::from_millis(250))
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

            if self.report_id_prefix {
                let mut with_id = [0u8; ATK_FRAME_LENGTH + 1];
                with_id[0] = self.report_id;
                with_id[1..].copy_from_slice(&payload);
                self.device.write_report(&with_id, timeout)?;
            } else {
                self.device.write_report(&payload, timeout)?;
            }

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
                let reply = Self::normalize_input(&report);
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
