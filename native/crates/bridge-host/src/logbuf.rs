//! A bounded in-memory log ring, exposed to the app over IPC.
//!
//! The host is a windows-subsystem process: in release there is no console, and
//! even in debug the user will never see it. A log the user can actually read
//! therefore has to live in two places — a file for after-the-fact forensics,
//! and a ring the UI can tail while it is open.
//!
//! The ring is deliberately small and lossy at the top: a runaway error loop
//! must not be able to grow the process.

use bridge_core::ipc::LogEntry;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// How many entries the ring keeps. 2000 lines is roughly an hour of a chatty
/// session and well under a megabyte.
pub const CAPACITY: usize = 2000;

#[derive(Clone, Default)]
pub struct LogBuffer {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    entries: VecDeque<LogEntry>,
    next_sequence: u64,
    started: Instant,
    dropped: u64,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            entries: VecDeque::with_capacity(CAPACITY),
            next_sequence: 0,
            started: Instant::now(),
            dropped: 0,
        }
    }
}

impl LogBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, level: &str, target: &str, message: String) {
        let mut inner = self.inner.lock();
        inner.next_sequence += 1;
        let sequence = inner.next_sequence;
        let ts_ms = inner.started.elapsed().as_millis() as u64;

        if inner.entries.len() == CAPACITY {
            inner.entries.pop_front();
            inner.dropped += 1;
        }
        inner.entries.push_back(LogEntry {
            seq: sequence,
            ts_ms,
            unix_ms: now_unix_ms(),
            level: level.to_string(),
            target: target.to_string(),
            message,
        });
    }

    /// Entries newer than `since`, in order, plus the newest sequence so the
    /// caller can continue from there.
    pub fn since(&self, since: u64, limit: usize) -> (Vec<LogEntry>, u64) {
        let inner = self.inner.lock();
        let entries: Vec<LogEntry> = inner
            .entries
            .iter()
            .filter(|entry| entry.seq > since)
            .take(limit.max(1))
            .cloned()
            .collect();
        (entries, inner.next_sequence)
    }

    /// How many entries the ring holds. Reported by  and tests.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.inner.lock().entries.len()
    }

    /// How many entries were evicted. A large number means the ring is too small
    /// for the log rate, which is worth surfacing.
    #[allow(dead_code)]
    pub fn dropped(&self) -> u64 {
        self.inner.lock().dropped
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// The tracing layer that feeds [`LogBuffer`].
pub struct BufferLayer {
    buffer: LogBuffer,
}

impl BufferLayer {
    pub fn new(buffer: LogBuffer) -> Self {
        Self { buffer }
    }
}

impl<S: Subscriber> Layer<S> for BufferLayer {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let metadata = event.metadata();
        let mut visitor = FieldsVisitor::default();
        event.record(&mut visitor);

        let message = if visitor.message.is_empty() {
            visitor.rest
        } else if visitor.rest.is_empty() {
            visitor.message
        } else {
            format!("{} {}", visitor.message, visitor.rest)
        };

        self.buffer
            .push(metadata.level().as_str(), metadata.target(), message);
    }
}

#[derive(Default)]
struct FieldsVisitor {
    message: String,
    rest: String,
}

impl Visit for FieldsVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.rest, "{}={} ", field.name(), value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.rest, "{}={:?} ", field.name(), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_is_bounded_and_reports_what_it_dropped() {
        let buffer = LogBuffer::new();
        for index in 0..(CAPACITY + 50) {
            buffer.push("INFO", "test", format!("line {index}"));
        }
        assert_eq!(buffer.len(), CAPACITY);
        assert_eq!(buffer.dropped(), 50);
    }

    #[test]
    fn since_returns_only_new_entries_and_the_new_marker() {
        let buffer = LogBuffer::new();
        buffer.push("INFO", "test", "one".into());
        let (entries, marker) = buffer.since(0, 100);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].message, "one");
        assert_eq!(marker, entries[0].seq);

        buffer.push("WARN", "test", "two".into());
        let (newer, marker2) = buffer.since(marker, 100);
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].level, "WARN");
        assert!(marker2 > marker);
    }

    #[test]
    fn a_limit_is_respected_without_losing_the_marker() {
        let buffer = LogBuffer::new();
        for index in 0..10 {
            buffer.push("INFO", "test", format!("{index}"));
        }
        let (entries, marker) = buffer.since(0, 3);
        assert_eq!(entries.len(), 3);
        assert_eq!(marker, 10);
    }
}
