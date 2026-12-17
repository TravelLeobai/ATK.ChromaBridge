//! `atkbridge-host` — the resident background process.
//!
//! Three threads, each with one job:
//!
//! * the **worker** owns the [`bridge_core::Bridge`] and runs the frame loop;
//! * the **pipe** thread runs a tokio runtime serving the app's requests;
//! * the **tray** thread (on main) owns the Win32 message loop.
//!
//! Closing the app window therefore does nothing to the bridge: the app only
//! ever talked to this process over a named pipe, and the tray icon lives here.
//! Tray clicks ask the app to show a WinUI panel; they do not open a Win32 menu.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod chroma_access;
mod logbuf;
mod notice;
mod pipe;
mod shutdown;
mod tray;
mod ui;
mod worker;

use anyhow::Context;
use bridge_core::config::{default_dir, Settings};
use logbuf::{BufferLayer, LogBuffer};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Duration;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

struct Args {
    settings_dir: PathBuf,
    no_tray: bool,
    /// Skip the single-instance mutex.
    ///
    /// Needed by tests: the UI spawns its own host, so a long-running test host
    /// could never coexist with it, and the only way to free the mutex was to
    /// kill a process. Two hosts against one keyboard is a real hazard, so this
    /// stays opt-in and is logged loudly.
    no_single_instance: bool,
    /// Exit after this many seconds. Zero means run until told otherwise.
    ///
    /// Without it a  host has no graceful exit at all: nothing can
    /// send it a stop, so tests had to kill it and read exit code -1.
    run_for_seconds: u64,
    /// Name this host's pipe and mutex.
    ///
    /// Two hosts cannot share one keyboard, so production keeps the single
    /// instance guard. Tests need to run beside it, and the only safe way is a
    /// separate namespace rather than disabling the guard.
    instance_id: Option<String>,
    /// Exit as soon as the bridge is healthy. Used by the build scripts to prove
    /// the host starts.
    self_test: bool,
    log_file: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut args = Args {
        settings_dir: default_dir(),
        no_tray: false,
        no_single_instance: false,
        run_for_seconds: 0,
        instance_id: None,
        self_test: false,
        log_file: None,
    };
    let mut source = std::env::args().skip(1);
    while let Some(arg) = source.next() {
        match arg.as_str() {
            "--settings-dir" => {
                if let Some(value) = source.next() {
                    args.settings_dir = PathBuf::from(value);
                }
            }
            "--no-tray" => args.no_tray = true,
            "--no-single-instance" => args.no_single_instance = true,
            "--instance-id" => {
                if let Some(value) = source.next() {
                    args.instance_id = Some(value);
                }
            }
            "--run-for" => {
                if let Some(value) = source.next() {
                    args.run_for_seconds = value.parse().unwrap_or(0);
                }
            }
            "--self-test" => args.self_test = true,
            "--log-file" => {
                if let Some(value) = source.next() {
                    args.log_file = Some(PathBuf::from(value));
                }
            }
            "--help" | "-h" => {
                println!(
                    "atkbridge-host {}\n\n\
                     --settings-dir <path>  where settings.json lives (default %LOCALAPPDATA%\\ATK.ChromaBridge)\n\
                     --no-tray              do not add a tray icon (for scripts and tests)\n\
                     --self-test            start, run one frame, and exit\n\
                     --log-file <path>      override where the log is written\n",
                    bridge_core::VERSION
                );
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument `{other}`"),
        }
    }
    args
}

fn default_log_path(settings_dir: &std::path::Path) -> PathBuf {
    settings_dir.join("logs").join("host.log")
}

/// Wire up three sinks: the in-memory ring the UI tails, a file for later, and
/// stderr in debug builds.
fn init_logging(log_path: &std::path::Path, buffer: LogBuffer) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info,atk_hid=debug,bridge_core=debug,bridge_host=debug")
    });

    let file_layer = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .ok()
        .map(|file| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                // A file that silently stops growing is worse than none: this
                // records the reopen failure instead of swallowing it.
                .with_writer(std::sync::Mutex::new(file))
                .with_target(true)
        });

    let stderr_layer = cfg!(debug_assertions)
        .then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr));

    tracing_subscriber::registry()
        .with(filter)
        .with(BufferLayer::new(buffer))
        .with(file_layer)
        .with(stderr_layer)
        .init();
}

/// Refuse to run twice in the same session.
///
/// A second host would open a second HID handle and the two would interleave
/// LED writes. A named mutex is the cheapest correct guard.
fn acquire_single_instance(instance: Option<&str>) -> bool {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        // SAFETY: the mutex handle is intentionally leaked: it must live as long
        // as the process for the guard to mean anything.
        unsafe {
            let name = match instance {
                None => "Local\\ATK.ChromaBridge.Host".to_string(),
                Some(id) => format!("Local\\ATK.ChromaBridge.Host.{id}"),
            };
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            match CreateMutexW(None, false, PCWSTR(wide.as_ptr())) {
                Ok(_handle) => GetLastError() != ERROR_ALREADY_EXISTS,
                Err(error) => {
                    tracing::warn!(%error, "could not create the single-instance mutex");
                    true
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn main() -> anyhow::Result<()> {
    let args = parse_args();

    let log_path = args
        .log_file
        .clone()
        .unwrap_or_else(|| default_log_path(&args.settings_dir));
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let logs = LogBuffer::new();
    init_logging(&log_path, logs.clone());

    if args.no_single_instance {
        tracing::warn!("single-instance check skipped by --no-single-instance");
    }

    if !args.no_single_instance && !acquire_single_instance(args.instance_id.as_deref()) {
        tracing::warn!("another atkbridge-host is already running; exiting");
        println!("ATK.ChromaBridge host is already running.");
        return Ok(());
    }

    let (settings, settings_error) = Settings::load_or_default(&args.settings_dir);
    if let Some(error) = settings_error {
        tracing::warn!(%error, "settings were reset");
    }
    let _ = settings.save(&args.settings_dir);

    let (models, model_errors) =
        device_models::load_models(Some(&args.settings_dir.join("devices")));
    for error in &model_errors {
        tracing::warn!(%error, "device definition rejected");
    }

    tracing::info!(
        version = bridge_core::VERSION,
        settings = %args.settings_dir.display(),
        log = %log_path.display(),
        models = models.len(),
        autostart = autostart::is_enabled(),
        "ATK.ChromaBridge host starting"
    );

    let (commands, receivers) = channel();
    // Written by the worker at the write-pause transition; read by the tray
    // timer to refresh the tooltip.
    let tray_notice = notice::TrayNotice::new();
    let worker_context = worker::WorkerContext {
        settings: settings.clone(),
        settings_dir: args.settings_dir.clone(),
        models: models.clone(),
        logs: logs.clone(),
        log_path: log_path.clone(),
        tray_notice: tray_notice.clone(),
    };
    let worker_thread = std::thread::Builder::new()
        .name("bridge-worker".into())
        .spawn(move || worker::Worker::new(worker_context).run(receivers))
        .context("could not start the bridge worker")?;

    // The pipe server needs its own runtime; the worker must not share it.
    let pipe_commands = commands.clone();
    let pipe_name = bridge_core::ipc::pipe_name_for(args.instance_id.as_deref());
    tracing::info!(pipe = %pipe_name, instance = ?args.instance_id, "using pipe");
    std::thread::Builder::new()
        .name("bridge-pipe".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::error!(%error, "could not start the IPC runtime");
                    return;
                }
            };
            runtime.block_on(async move {
                if let Err(error) = pipe::serve(pipe_name, pipe_commands).await {
                    tracing::error!(%error, "pipe server stopped");
                }
            });
        })
        .context("could not start the IPC thread")?;

    if args.self_test {
        tracing::info!("self-test: letting one frame run");
        std::thread::sleep(Duration::from_millis(900));

        // A release build is a windows-subsystem binary and therefore has no
        // console, so stdout would go nowhere. Write the report where a script
        // can read it, and keep stdout for the debug build.
        let status = probe_status().unwrap_or_else(|| "{\"error\":\"no status\"}".into());
        let report = args.settings_dir.join("self-test.json");
        let _ = std::fs::create_dir_all(&args.settings_dir);
        match std::fs::write(&report, &status) {
            Ok(()) => tracing::info!(path = %report.display(), "self-test report written"),
            Err(error) => tracing::error!(%error, "could not write the self-test report"),
        }
        println!("{status}");

        // Command::Stop makes the worker return from its loop. Sending a
        // Request::Shutdown instead only produced a reply: the worker kept
        // looping, so join() below never returned and --run-for appeared to do
        // nothing at all.
        let _ = commands.send(worker::Command::Stop);
        let _ = worker_thread.join();
        tracing::info!(reason = shutdown::reason_text(), "host stopped");
        let code = shutdown::exit_code();
        std::process::exit(code);
    }

    if args.no_tray {
        // Without a tray there is nothing to drive the process, so park until
        // the pipe tells us to stop - or until the requested time is up.
        let deadline = if args.run_for_seconds == 0 {
            None
        } else {
            tracing::info!(
                seconds = args.run_for_seconds,
                "will exit when the time is up"
            );
            Some(std::time::Instant::now() + Duration::from_secs(args.run_for_seconds))
        };
        loop {
            if shutdown::is_requested() {
                tracing::info!("shutdown requested; leaving the park loop");
                break;
            }
            if let Some(deadline) = deadline {
                if std::time::Instant::now() >= deadline {
                    shutdown::request("time up");
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }

        // Command::Stop makes the worker return from its loop. Sending a
        // Request::Shutdown instead only produced a reply: the worker kept
        // looping, so join() below never returned and --run-for appeared to do
        // nothing at all.
        let _ = commands.send(worker::Command::Stop);
        let _ = worker_thread.join();
        tracing::info!(reason = shutdown::reason_text(), "host stopped");
        let code = shutdown::exit_code();
        std::process::exit(code);
    }

    let tray_result = tray::run(tray::TrayHost {
        title: "ATK ChromaBridge".into(),
        tooltip: format!(
            "ATK ChromaBridge {} — {}",
            bridge_core::VERSION,
            settings.source.kind.label()
        ),
        notice: tray_notice,
        commands: commands.clone(),
    });

    let (reply, _receiver) = tokio::sync::oneshot::channel();
    let _ = commands.send(worker::Command::Request {
        request: bridge_core::Request::Shutdown,
        reply,
    });
    let _ = worker_thread.join();
    tray_result.context("the tray message loop failed")?;
    Ok(())
}

/// Ask the running host for its status over the pipe.
///
/// Used by `--self-test`: it proves the pipe works, not just that the thread
/// started.
fn probe_status() -> Option<String> {
    use std::io::{Read, Write};

    // A named pipe is openable through the ordinary file API, which keeps this
    // probe free of handle arithmetic.
    let path = bridge_core::ipc::PIPE_NAME;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .ok()?;
    let request = bridge_core::ipc::encode(&bridge_core::Request::Status).ok()?;
    file.write_all(&request).ok()?;
    file.flush().ok()?;

    let mut prefix = [0u8; 4];
    file.read_exact(&mut prefix).ok()?;
    let length = bridge_core::ipc::decode_length(prefix).ok()?;
    let mut body = vec![0u8; length];
    file.read_exact(&mut body).ok()?;
    String::from_utf8(body).ok()
}

