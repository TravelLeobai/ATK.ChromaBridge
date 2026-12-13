//! One place that says "stop", and everyone who has to hear it.
//!
//! The host used to answer a shutdown request with `std::process::exit(0)`. That
//! kills the process from inside whichever thread happened to be serving the
//! request: the GPU capture is never torn down, the worker never joins, the log
//! is never flushed, and nothing records why the process ended. It also makes a
//! clean exit indistinguishable from a crash to anything watching the exit code.
//!
//! So: a flag, checked by the loops that own resources, and a single ordered
//! shutdown in `main`.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Why the host is going away. Kept as a number so it can live in a static.
mod reason {
    pub const NONE: u8 = 0;
    pub const REQUESTED: u8 = 1;
    pub const TIME_UP: u8 = 2;
    pub const SIGNALLED: u8 = 3;
    pub const FAILED: u8 = 4;
}

static QUIT: AtomicBool = AtomicBool::new(false);
static REASON: AtomicU8 = AtomicU8::new(reason::NONE);

/// Ask the host to stop. Safe to call from any thread, any number of times.
pub fn request(why: &'static str) {
    let code = match why {
        "time up" => reason::TIME_UP,
        "signal" => reason::SIGNALLED,
        "failure" => reason::FAILED,
        _ => reason::REQUESTED,
    };
    REASON.store(code, Ordering::SeqCst);
    QUIT.store(true, Ordering::SeqCst);
}

pub fn is_requested() -> bool {
    QUIT.load(Ordering::SeqCst)
}

/// Human-readable reason, for the final log line and the exit code.
pub fn reason_text() -> &'static str {
    match REASON.load(Ordering::SeqCst) {
        reason::REQUESTED => "shutdown requested",
        reason::TIME_UP => "the requested run time elapsed",
        reason::SIGNALLED => "terminated by signal",
        reason::FAILED => "a subsystem failed",
        _ => "unknown",
    }
}

/// Exit code matching the reason.
///
/// A run that reached its end is a success; one that was asked to stop is also a
/// success; a failure is not.
pub fn exit_code() -> i32 {
    match REASON.load(Ordering::SeqCst) {
        reason::FAILED => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_visible_and_carries_a_reason() {
        request("test");
        assert!(is_requested());
        assert_eq!(reason_text(), "shutdown requested");
        assert_eq!(exit_code(), 0);
    }

    #[test]
    fn a_time_up_run_is_still_a_success() {
        request("time up");
        assert_eq!(reason_text(), "the requested run time elapsed");
        assert_eq!(exit_code(), 0);
    }
}
