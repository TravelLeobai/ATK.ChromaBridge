//! Standalone probe for the Windows LampArray WinRT path.
//!
//! Two variants for the C-line contrast experiment (ChatGPT 2026-12-16):
//!   V1 (default)  — original behaviour: enumerate + `FromIdAsync().join()` on the
//!                   calling (main) thread. Kept as the failure baseline.
//!   V2 (`--mta`)  — a fresh dedicated thread that explicitly `RoInitialize(MTA)`,
//!                   records the real apartment type + init HRESULT, then does the
//!                   same enumeration + `FromIdAsync` on that MTA thread.
//!
//! Both emit staged, timestamped logs so a hang can be localised to a specific
//! phase (call blocked vs. async object returned but never completes), and both
//! are guarded by a process-level watchdog timeout so the probe cannot hang the
//! experiment forever. No bridge-core / atkbridge-cli dependency: the point is to
//! isolate the WinRT path itself.
//!
//! STA-deadlock is a HYPOTHESIS, not a confirmed finding: V1 logs its actual
//! apartment type so we can tell whether the main thread is even STA.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn log(stage: &str) {
    let start = START.get_or_init(Instant::now);
    println!("[{:>8.3}s] {}", start.elapsed().as_secs_f64(), stage);
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mta = args.iter().any(|a| a == "--mta");
    let timeout_secs: u64 = args
        .iter()
        .position(|a| a == "--timeout")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);

    START.get_or_init(Instant::now);
    log(if mta { "V2 MTA probe start" } else { "V1 main-thread probe start" });
    log(&format!("process-level watchdog timeout = {timeout_secs}s"));

    // Watchdog: a separate thread that force-exits the process if the probe has
    // not finished in time. process::exit terminates all threads, including one
    // blocked inside a WinRT join().
    let done = Arc::new(AtomicBool::new(false));
    {
        let done = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(timeout_secs));
            if !done.load(Ordering::SeqCst) {
                log(&format!("PROCESS TIMEOUT after {timeout_secs}s — probe did not finish; forcing exit(2)"));
                std::process::exit(2);
            }
        });
    }

    let result = if mta { imp::run_mta() } else { imp::run_main_thread() };
    done.store(true, Ordering::SeqCst);
    match result {
        Ok(()) => {
            log("probe finished OK");
            std::process::exit(0);
        }
        Err(e) => {
            log(&format!("probe finished with error: {e}"));
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::log;
    use std::time::Instant;
    use windows::core::HSTRING;
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Lights::LampArray;
    use windows::Win32::System::Com::{CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER};
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

    fn apartment_name(t: APTTYPE) -> String {
        // APTTYPE values: STA=2, MTA=1, NA=3, MAINSTA=4 (win32 APTTYPE enum).
        match t.0 {
            1 => "MTA".to_string(),
            2 => "STA".to_string(),
            3 => "NA".to_string(),
            4 => "MAINSTA".to_string(),
            other => format!("APTTYPE({other})"),
        }
    }

    fn qualifier_name(q: APTTYPEQUALIFIER) -> &'static str {
        match q.0 {
            0 => "NONE",
            1 => "IMPLICIT_MTA",
            2 => "NA_ON_STA",
            3 => "NA_ON_MTA",
            4 => "NA_ON_MAINSTA",
            5 => "APPLICATION_STA",
            _ => "other",
        }
    }

    fn record_apartment(label: &str) {
        let mut apt = APTTYPE::default();
        let mut qual = APTTYPEQUALIFIER::default();
        match unsafe { CoGetApartmentType(&mut apt, &mut qual) } {
            Ok(()) => log(&format!(
                "{label}: apartment={} ({}) qualifier={} ({})",
                apartment_name(apt),
                apt.0,
                qualifier_name(qual),
                qual.0
            )),
            Err(e) => log(&format!("{label}: CoGetApartmentType failed: {e}")),
        }
    }

    /// V1: original behaviour on the calling (main) thread. Records the main
    /// thread's real apartment so the STA hypothesis can be checked.
    pub fn run_main_thread() -> Result<(), String> {
        record_apartment("V1 main thread (before any WinRT call)");
        probe()
    }

    /// V2: a fresh dedicated thread, explicitly initialised MTA, doing the whole
    /// enumeration + FromIdAsync on that thread, then paired RoUninitialize.
    pub fn run_mta() -> Result<(), String> {
        let handle = std::thread::Builder::new()
            .name("lamp-probe-mta".into())
            .spawn(|| {
                log("V2 worker: RoInitialize(RO_INIT_MULTITHREADED) invoking");
                let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
                match &init {
                    Ok(()) => log("V2 worker: RoInitialize returned S_OK"),
                    Err(e) => log(&format!("V2 worker: RoInitialize HRESULT={:#010x} ({e})", e.code().0)),
                }
                record_apartment("V2 worker (after RoInitialize)");
                let r = probe();
                // Pair the cleanup with the init; RoUninitialize is void in windows-rs.
                unsafe { RoUninitialize() };
                log("V2 worker: RoUninitialize called");
                r
            })
            .map_err(|e| format!("spawn MTA thread failed: {e}"))?;
        handle.join().map_err(|_| "MTA worker thread panicked".to_string())?
    }

    fn probe() -> Result<(), String> {
        log("WinRT initialization / GetDeviceSelector start");
        let selector: HSTRING = LampArray::GetDeviceSelector()
            .map_err(|e| format!("GetDeviceSelector failed: {e}"))?;
        log(&format!("selector={}", selector.to_string_lossy()));
        // ChatGPT 2026-12-16: record the apartment AFTER the first WinRT call too —
        // CO_E_NOTINITIALIZED before the call does not prove STA; WinRT may auto-init
        // an implicit MTA (APTTYPEQUALIFIER_IMPLICIT_MTA). Don't assume STA.
        record_apartment("after GetDeviceSelector (post first WinRT call)");

        log("Device enumeration start (FindAllAsyncAqsFilter)");
        let op = DeviceInformation::FindAllAsyncAqsFilter(&selector)
            .map_err(|e| format!("FindAllAsync call failed: {e}"))?;
        log("Device enumeration: async object returned, joining");
        let collection = op.join().map_err(|e| format!("FindAllAsync did not complete: {e}"))?;
        let count = collection.Size().unwrap_or(0);
        log(&format!("Device enumeration completed: count={count}"));
        record_apartment("before FromIdAsync");

        for index in 0..count {
            let info = collection
                .GetAt(index)
                .map_err(|e| format!("GetAt({index}) failed: {e}"))?;
            let id: HSTRING = info.Id().unwrap_or_default();
            log(&format!("[{index}] id={}", id.to_string_lossy()));

            log(&format!("[{index}] FromIdAsync invocation"));
            let started = Instant::now();
            let op = match LampArray::FromIdAsync(&id) {
                Ok(op) => op,
                Err(e) => {
                    log(&format!("[{index}] FromIdAsync CALL failed elapsed_ms={} error={e}", started.elapsed().as_millis()));
                    continue;
                }
            };
            log(&format!("[{index}] FromIdAsync async object returned elapsed_ms={}", started.elapsed().as_millis()));
            match op.join() {
                Ok(lamp) => {
                    log(&format!("[{index}] async completed / GetResults OK elapsed_ms={}", started.elapsed().as_millis()));
                    let kind = lamp.LampArrayKind().map(|k| k.0).unwrap_or(-1);
                    let lamps = lamp.LampCount().unwrap_or(-1);
                    let available = lamp.IsAvailable().unwrap_or(false);
                    log(&format!("[{index}] LampArray properties read: lamp_count={lamps} kind={kind} is_available={available}"));
                }
                Err(e) => log(&format!("[{index}] async join FAILED elapsed_ms={} error={e}", started.elapsed().as_millis())),
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
fn main() {
    println!("lamp-probe only runs on Windows");
}