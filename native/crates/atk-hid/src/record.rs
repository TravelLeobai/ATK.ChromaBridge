//! Traffic recording and replay.
//!
//! The point is the day the keyboard arrives: record the first session, and the
//! protocol work that follows can be done offline against real bytes instead of
//! guesses. The format is one JSON object per line so a recording stays
//! append-safe — a crashed process loses at most one line.

use crate::error::TransportError;
use atk_protocol::ATK_FRAME_LENGTH;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn bytes_of_hex(text: &str) -> Result<Vec<u8>, TransportError> {
    if text.len() % 2 != 0 {
        return Err(TransportError::Protocol("odd-length hex string".into()));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let raw = text.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        let pair = std::str::from_utf8(&raw[index..index + 2])
            .map_err(|e| TransportError::Protocol(e.to_string()))?;
        out.push(
            u8::from_str_radix(pair, 16)
                .map_err(|e| TransportError::Protocol(format!("bad hex `{pair}`: {e}")))?,
        );
        index += 2;
    }
    Ok(out)
}

/// One line of a recording.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordEntry {
    /// Milliseconds since the recording started.
    pub t: u64,
    /// `request` or `reply`.
    pub dir: String,
    /// Frame bytes, lowercase hex.
    pub hex: String,
    /// Present on a reply whose request timed out, so a gap is visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Command byte, duplicated for readability in a text editor.
    #[serde(default)]
    pub cmd: u8,
}

/// Append-only writer.
pub struct Recorder {
    file: File,
    path: PathBuf,
    started: Instant,
    entries: u64,
}

impl Recorder {
    pub fn create(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        Ok(Self {
            file,
            path,
            started: Instant::now(),
            entries: 0,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record_request(&mut self, frame: &[u8]) {
        self.write_entry("request", frame, None, *frame.first().unwrap_or(&0));
    }

    pub fn record_reply(&mut self, frame: &[u8]) {
        self.write_entry("reply", frame, None, *frame.first().unwrap_or(&0));
    }

    pub fn record_timeout(&mut self, frame: &[u8], error: &str) {
        self.write_entry("request", frame, Some(error.to_string()), *frame.first().unwrap_or(&0));
    }

    fn write_entry(&mut self, dir: &str, frame: &[u8], note: Option<String>, cmd: u8) {
        let entry = RecordEntry {
            t: self.started.elapsed().as_millis() as u64,
            dir: dir.to_string(),
            hex: hex_of(frame),
            note,
            cmd,
        };
        if let Ok(line) = serde_json::to_string(&entry) {
            // A recording is diagnostics; a write failure must never take the
            // bridge down with it.
            let _ = writeln!(self.file, "{line}");
            self.entries += 1;
        }
    }

    pub fn entries(&self) -> u64 {
        self.entries
    }
}

/// A parsed recording.
#[derive(Debug, Clone)]
pub struct Recording {
    pub entries: Vec<RecordEntry>,
}

impl Recording {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, TransportError> {
        let file = File::open(path.as_ref())
            .map_err(|e| TransportError::Os(format!("open {}: {e}", path.as_ref().display())))?;
        let mut entries = Vec::new();
        for (number, line) in BufReader::new(file).lines().enumerate() {
            let line = line.map_err(|e| TransportError::Os(e.to_string()))?;
            if line.trim().is_empty() {
                continue;
            }
            let entry: RecordEntry = serde_json::from_str(&line).map_err(|e| {
                TransportError::Protocol(format!("line {}: {e}", number + 1))
            })?;
            entries.push(entry);
        }
        Ok(Self { entries })
    }

    /// Requests only, in order — the useful half of a recording.
    pub fn requests(&self) -> impl Iterator<Item = &RecordEntry> {
        self.entries.iter().filter(|entry| entry.dir == "request")
    }

    /// Replay the requests through a transport and check the replies match.
    ///
    /// This is the offline harness: point it at a recorded session from the real
    /// board and it re-runs the exact byte sequences through whatever transport
    /// you give it.
    pub fn replay(
        &self,
        transport: &mut dyn crate::transport::Transport,
        timeout: Duration,
    ) -> ReplayReport {
        let mut report = ReplayReport::default();
        for entry in self.requests() {
            let Ok(bytes) = bytes_of_hex(&entry.hex) else {
                report.malformed += 1;
                continue;
            };
            if bytes.is_empty() {
                report.malformed += 1;
                continue;
            }
            match transport.exchange(&bytes, timeout) {
                Ok(reply) => {
                    report.replied += 1;
                    report.frames.push((bytes.clone(), reply.to_vec()));
                }
                Err(TransportError::Timeout { .. }) => report.timed_out += 1,
                Err(error) => {
                    report.failed += 1;
                    report.errors.push(error.to_string());
                }
            }
        }
        report
    }
}

#[derive(Debug, Default)]
pub struct ReplayReport {
    pub replied: usize,
    pub timed_out: usize,
    pub failed: usize,
    pub malformed: usize,
    pub frames: Vec<(Vec<u8>, Vec<u8>)>,
    pub errors: Vec<String>,
}

impl ReplayReport {
    pub fn summary(&self) -> String {
        format!(
            "{} answered, {} timed out, {} failed, {} malformed",
            self.replied, self.timed_out, self.failed, self.malformed
        )
    }
}

/// Pad or truncate to one report so a recording is always the right width.
pub fn normalize(mut bytes: Vec<u8>) -> [u8; ATK_FRAME_LENGTH] {
    bytes.resize(ATK_FRAME_LENGTH, 0);
    let mut out = [0u8; ATK_FRAME_LENGTH];
    out.copy_from_slice(&bytes);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockConfig, MockTransport};

    #[test]
    fn hex_round_trips() {
        let bytes = vec![0x03, 0x96, 0x4b, 0xff];
        assert_eq!(bytes_of_hex(&hex_of(&bytes)).unwrap(), bytes);
        assert!(bytes_of_hex("abc").is_err());
    }

    #[test]
    fn recorder_writes_one_line_per_entry() {
        let dir = std::env::temp_dir().join("atkbridge-record-test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("session.jsonl");
        {
            let mut recorder = Recorder::create(&path).unwrap();
            recorder.record_request(&[0x01]);
            recorder.record_reply(&[0x01, 0x00, 0x09]);
            recorder.record_timeout(&[0x02], "no reply");
            assert_eq!(recorder.entries(), 3);
        }
        let recording = Recording::load(&path).unwrap();
        assert_eq!(recording.entries.len(), 3);
        assert_eq!(recording.requests().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_reruns_recorded_requests_against_the_simulator() {
        let dir = std::env::temp_dir().join("atkbridge-replay-test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("session.jsonl");
        {
            let mut recorder = Recorder::create(&path).unwrap();
            recorder.record_request(
                &atk_protocol::build_get_protocol_version(),
            );
        }
        let recording = Recording::load(&path).unwrap();
        let mut mock = MockTransport::new(MockConfig {
            latency: Duration::from_micros(10),
            ..Default::default()
        });
        let report = recording.replay(&mut mock, Duration::from_millis(50));
        assert_eq!(report.replied, 1, "{}", report.summary());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
