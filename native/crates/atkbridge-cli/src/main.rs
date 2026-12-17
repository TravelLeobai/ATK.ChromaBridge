//! `atkbridge` — the diagnostics and calibration CLI.
//!
//! Designed for the day the keyboard arrives. Every command defaults to
//! read-only; the two that write are `light` and `glow`, and both refuse to run
//! unless `--allow-write` is passed explicitly.
//!
//! Nothing here requires the host process to be running.

mod backend;
mod lamparray_cmd;
mod lamparray_test_cmd;
mod restore;
mod velota;

use atk_hid::error::TransportError;
use atk_hid::record::Recording;
use atk_hid::transport::Transport;
use atk_hid::{AtkSession, SessionInfo};
use atk_protocol as proto;
use atk_protocol::SafetyPolicy;
use bridge_core::config::Settings;
use device_models::{DeviceModel, Evidence};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BANNER: &str = concat!(
    "atkbridge ",
    env!("CARGO_PKG_VERSION"),
    " — read-only unless told otherwise"
);

struct Options {
    json: bool,
    allow_write: bool,
    settings_dir: Option<PathBuf>,
    timeout_ms: u64,
    mock_latency_us: u64,
    mock_drop: f64,
    record: Option<PathBuf>,
    mock_only: bool,
    budget: Option<usize>,
    /// Which display to sample, and how long to run, for the capture probe.
    monitor: usize,
    frames: u64,
    frames_overridden: bool,
    ppm: Option<PathBuf>,
    /// `--require-real`: real device or a clear error; never the simulator.
    require_real: bool,
    /// `--simulator`: the simulator, explicitly. The only way to reach it.
    simulator: bool,
    /// `--hold-ms` for the key-restore transaction (capped at 5000).
    hold_ms: u64,
    /// `--state-file` for the key-restore transaction's durable original state.
    state_file: Option<PathBuf>,
    /// `--burst` for velota-test pipeline: frames sent in one pipelined batch.
    burst: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            json: false,
            allow_write: false,
            settings_dir: None,
            timeout_ms: 900,
            // The simulator's default must not look like a measurement.
            mock_latency_us: 900,
            mock_drop: 0.0,
            record: None,
            mock_only: false,
            budget: None,
            monitor: 0,
            frames: 10,
            frames_overridden: false,
            ppm: None,
            require_real: false,
            simulator: false,
            hold_ms: 5000,
            state_file: None,
            burst: 2,
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_help();
        return;
    }

    let mut options = Options::default();
    let mut command: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "--json" => options.json = true,
            "--allow-write" => options.allow_write = true,
            "--settings-dir" => {
                index += 1;
                options.settings_dir = args.get(index).map(PathBuf::from);
            }
            "--timeout-ms" => {
                index += 1;
                options.timeout_ms = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(900);
            }
            "--mock-latency-us" => {
                index += 1;
                options.mock_latency_us = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(900);
            }
            "--mock-drop" => {
                index += 1;
                options.mock_drop = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0.0);
            }
            "--record" => {
                index += 1;
                options.record = args.get(index).map(PathBuf::from);
            }
            "--mock" => {
                // Legacy alias: --mock now means the explicit simulator flag.
                options.mock_only = true;
                options.simulator = true;
            }
            "--simulator" => {
                options.simulator = true;
                options.mock_only = true;
            }
            "--require-real" => options.require_real = true,
            "--hold-ms" => {
                index += 1;
                options.hold_ms = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(5000);
            }
            "--state-file" => {
                index += 1;
                options.state_file = args.get(index).map(PathBuf::from);
            }
            "--burst" => {
                index += 1;
                options.burst = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(2);
            }
            "--monitor" => {
                index += 1;
                options.monitor = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
            }
            "--frames" => {
                index += 1;
                options.frames = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(10);
                options.frames_overridden = true;
            }
            "--ppm" => {
                index += 1;
                options.ppm = args.get(index).map(PathBuf::from);
            }
            "--budget" => {
                index += 1;
                options.budget = args.get(index).and_then(|value| value.parse().ok());
            }
            "-h" | "--help" => {
                print_help();
                return;
            }
            other if other.starts_with('-') => {
                if command.as_deref() == Some("lamparray") {
                    positional.push(other.to_string());
                } else {
                    eprintln!("unknown option `{other}`\n");
                    print_help();
                    std::process::exit(2);
                }
            }
            other => {
                if command.is_none() {
                    command = Some(other.to_string());
                } else {
                    positional.push(other.to_string());
                }
            }
        }
        index += 1;
    }

    let Some(command) = command else {
        print_help();
        return;
    };

    if options.require_real && options.simulator {
        eprintln!("error: --require-real and --simulator are mutually exclusive; nothing was sent");
        std::process::exit(2);
    }

    let result = match command.as_str() {
        "devices" => cmd_devices(&options),
        "inspect" => cmd_inspect(&options, positional.first().map(String::as_str)),
        "capabilities" => cmd_capabilities(&options),
        "hid-descriptor" => cmd_hid_descriptor(&options),
        "replay" => cmd_replay(&options, positional.first()),
        "validate" => cmd_validate(&options),
        "benchmark" => cmd_benchmark(&options, &positional),
        "light" => cmd_light(&options, &positional),
        "key-light" => cmd_key_light(&options, &positional),
        "key-restore" => cmd_key_restore(&options, &positional),
        "velota-test" => velota::run(&options, &positional),
        "glow" => cmd_glow(&options, &positional),
        "models" => cmd_models(&options),
        "probe" => cmd_probe(&options),
        "chroma" => cmd_chroma(&options, &positional),
        "capture" => cmd_capture(&options, &positional),
        "lamparray" => {
            let test_options = lamparray_test_cmd::TestOptions {
                mock: options.mock_only,
                json: options.json,
                frames: options.frames_overridden.then_some(options.frames as usize),
                fps: None,
                topology: None,
            };
            lamparray_cmd::run_with_options(&positional, test_options).map_err(|error| error.into())
        }
        other => {
            eprintln!("unknown command `{other}`\n");
            print_help();
            std::process::exit(2);
        }
    };

    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// capture: prove the GPU screen sampler against the real display
// ---------------------------------------------------------------------------

/// `capture [WxH]` — sample the real screen through the GPU and print what came
/// back.
///
/// The point of this command is evidence: it prints the backend name, whether the
/// sampler is simulated, per-region hex colours, per-sample latency, and can dump
/// the grid as an image. Compare a region here against a screenshot of the same
/// area and the numbers either agree or they do not.
fn cmd_capture(options: &Options, positional: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (cols, rows) = parse_grid(positional.first().map(String::as_str));
    let mut sampler = capture_backend::open_gpu_sampler(options.monitor)?;

    let status = sampler.status();
    println!("backend    : {}", status.backend);
    println!("simulated  : {}", status.simulated);
    println!("available  : {}", status.available);
    for monitor in &status.monitors {
        let marker = if monitor.index == options.monitor {
            "*"
        } else {
            " "
        };
        println!(" {} {}", marker, monitor.label());
    }

    let regions: Vec<lighting_engine::SampleRegion> = (0..rows)
        .flat_map(|row| {
            (0..cols).map(move |col| {
                lighting_engine::SampleRegion::new(
                    col as f32 / cols as f32,
                    row as f32 / rows as f32,
                    1.0 / cols as f32,
                    1.0 / rows as f32,
                )
            })
        })
        .collect();

    let frames = options.frames.max(1);
    let mut last: Vec<lighting_engine::Rgb8> = Vec::new();
    let mut timings = Vec::with_capacity(frames as usize);

    for _ in 0..frames {
        let started = Instant::now();
        let colours = sampler.sample(&regions)?;
        timings.push(started.elapsed().as_secs_f64() * 1e3);
        last = colours;
        // Roughly one display refresh: the capture only produces a frame when
        // something on screen changed.
        std::thread::sleep(Duration::from_millis(16));
    }

    if last.len() != regions.len() {
        return Err(format!(
            "the sampler returned {} colours for {} regions",
            last.len(),
            regions.len()
        )
        .into());
    }

    println!("\n{}x{} grid over the whole display:", cols, rows);
    for row in 0..rows {
        let mut line = String::new();
        for col in 0..cols {
            let colour = last[row * cols + col];
            line.push_str(&format!(
                "{:02x}{:02x}{:02x} ",
                colour.r, colour.g, colour.b
            ));
        }
        println!("  {line}");
    }

    let mut sorted = timings.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = sorted[sorted.len() / 2];
    let p95 = sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)];
    println!("\nper-sample cost: p50 {p50:.2} ms, p95 {p95:.2} ms over {frames} samples");
    println!(
        "upstream reports: {} samples taken, last sample {:.2} ms",
        sampler.status().samples,
        sampler.status().last_sample_ms
    );

    if let Some(path) = &options.ppm {
        write_ppm(path, &last, cols, rows)?;
        println!("wrote {}", path.display());
    }

    if options.json {
        let cells: Vec<String> = last
            .iter()
            .map(|colour| format!("{:02x}{:02x}{:02x}", colour.r, colour.g, colour.b))
            .collect();
        println!(
            "\n{}",
            serde_json::json!({
                "backend": status.backend,
                "simulated": status.simulated,
                "cols": cols,
                "rows": rows,
                "cells": cells,
                "p50_ms": p50,
                "p95_ms": p95,
            })
        );
    }
    Ok(())
}

fn parse_grid(argument: Option<&str>) -> (usize, usize) {
    let Some(text) = argument else {
        return (8, 6);
    };
    let mut parts = text.split(['x', 'X']);
    let cols = parts.next().and_then(|part| part.parse::<usize>().ok());
    let rows = parts.next().and_then(|part| part.parse::<usize>().ok());
    match (cols, rows) {
        (Some(cols), Some(rows)) if cols > 0 && rows > 0 && cols <= 64 && rows <= 64 => {
            (cols, rows)
        }
        _ => {
            eprintln!("ignoring `{text}`: expected WxH such as 8x6");
            (8, 6)
        }
    }
}

/// Write the sampled grid as a binary PPM, one block per region.
///
/// PPM because it needs no encoder and no dependency: the point is to look at the
/// colours, and every image viewer opens a P6 file.
fn write_ppm(
    path: &std::path::Path,
    colours: &[lighting_engine::Rgb8],
    cols: usize,
    rows: usize,
) -> std::io::Result<()> {
    const BLOCK: usize = 64;
    let width = cols * BLOCK;
    let height = rows * BLOCK;

    let mut header = format!("P6\n{width} {height}\n255\n").into_bytes();
    let mut body = vec![0u8; width * height * 3];
    for (index, colour) in colours.iter().enumerate() {
        let col = index % cols;
        let row = index / cols;
        for y in 0..BLOCK {
            for x in 0..BLOCK {
                let offset = ((row * BLOCK + y) * width + (col * BLOCK + x)) * 3;
                body[offset] = colour.r;
                body[offset + 1] = colour.g;
                body[offset + 2] = colour.b;
            }
        }
    }
    header.extend_from_slice(&body);
    std::fs::write(path, header)?;
    Ok(())
}

fn print_help() {
    println!(
        "{BANNER}\n\n\
    USAGE:\n    atkbridge <command> [options]\n\n\
    COMMANDS (all read-only unless noted):\n\
      devices           list HID collections and simulated devices\n\
      inspect [model]   open the device and read its status block\n\
      capabilities      what the device model declares, and how well supported it is\n\
      hid-descriptor    dump and parse the report descriptor of the matched collection\n\
      probe             try each ATK vendor collection and report which one answers\n\
      validate          check the built-in device definitions\n\
      models            list loaded device definitions and where they came from\n\
      replay <file>     re-run a recorded session against the simulator\n\
      benchmark --mock  measure the pipeline with the simulator (never a hardware result)\n\
      light <led> <rrggbb> [--allow-write]\n\
                        write one LED; refuses without --allow-write.\n\
                        Real device required unless --simulator is explicit;\n\
                        never falls back to the simulator silently\n\
      key-light <key>   read one key's stored colour (read-only, real device;\n\
                        --simulator reads the simulator explicitly)\n\
      velota-test esc|contrast|live FILE|plane FILE|gamma [L1,L2,...]\n\
                    --require-real --allow-write --state-file PATH\n\
                        FUZZY63 V2 temporary RGB test (5 s maximum).\n\
                        live: 63 RGB triples from a file modified <900 ms ago.\n\
                        plane: {{\"upper\":...,\"lower\":...}} per-key plane colours\n\
                        (63-triple arrays or sparse key->colour maps).\n\
                        gamma: contiguous gray blocks, default 16,32,64,128,192,255.\n\
      key-restore [key] [rrggbb] [--allow-write]\n\
                        single-key restore transaction: persist original state,\n\
                        one test write, readback, hold <=5s, automatic restore\n\
                        + readback + board-effect check. Defaults: key 0, 000040.\n\
                        --hold-ms N --state-file PATH\n\
      glow <rrggbb> [--allow-write] [--budget N]\n\
                        sweep every LED once; refuses without --allow-write.\n\
                        Simulator only with --simulator; real runs stay behind\n\
                        the write gate\n\
      capture [WxH]     sample the real screen on the GPU and print region colours\n\
      chroma            what the Razer stack on this machine can actually do\n\
      lamparray <cmd>   LampArray diagnostics and virtual-device M3 tests\n\n\
    OPTIONS:\n\
      --monitor <n>          display index for capture (default 0)\n\
      --frames <n>           samples to take (default 10)\n\
      --ppm <file>           also write the sampled grid as a PPM image\n\
      --json                 machine-readable output\n\
      --settings-dir <dir>   where device overrides live\n\
      --timeout-ms <n>       per-report timeout (default 900)\n\
      --record <file>        append every exchange to a JSONL recording\n\
      --mock-latency-us <n>  simulator round-trip time (default 900)\n\
      --mock-drop <0..1>     simulator report loss rate (default 0)\n\
      --require-real         real device or a clear error + non-zero exit;\n\
                             never the simulator (reads and writes alike)\n\
      --simulator            target the simulator explicitly (alias: --mock);\n\
                             skips HID enumeration entirely. Mutually exclusive\n\
                             with --require-real\n\
      --hold-ms <n>          key-restore hold time, capped at 5000 (default 5000)\n\
      --burst <n>            velota-test pipeline frames per overlapped batch, 1..=4 (default 2)\n\
      --state-file <path>    key-restore durable original-state file\n\
                             (default key-restore-state.json in the cwd)\n\n\
    Every --json result carries provenance: backend (real/simulator),\n\
    simulated, device_present, vid, pid, firmware.\n"
    );
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn load_models(options: &Options) -> Vec<DeviceModel> {
    let dir = options
        .settings_dir
        .clone()
        .map(|dir| dir.join("devices"))
        .unwrap_or_else(device_models::user_device_dir);
    let (models, errors) = device_models::load_models(Some(&dir));
    for error in &errors {
        eprintln!("warning: {error}");
    }
    models
}

fn mock_session(model: &DeviceModel, options: &Options) -> AtkSession {
    use atk_hid::mock::{MockConfig, MockTransport};
    let transport = MockTransport::new(MockConfig {
        latency: Duration::from_micros(options.mock_latency_us),
        drop_rate: options.mock_drop,
        led_count: model.lighting.led_count as usize,
        ..Default::default()
    });
    let info = SessionInfo {
        product: Some(model.display_name.clone()),
        manufacturer: Some("ATK ChromaBridge simulator".into()),
        transport: transport.describe(),
        simulated: true,
        ..Default::default()
    };
    let mut session = AtkSession::new(Box::new(transport), SafetyPolicy::default(), info);
    session.set_timeouts(
        Duration::from_millis(options.timeout_ms),
        Duration::from_millis(options.timeout_ms),
    );
    session
}

fn hardware_session(
    candidate: &atk_hid::win::HidCandidate,
    options: &Options,
) -> Result<AtkSession, TransportError> {
    let platform = atk_hid::transport::RealTransport::open(candidate)?;
    let info = SessionInfo {
        product: candidate.product.clone(),
        manufacturer: candidate.manufacturer.clone(),
        vendor_id: candidate.vendor_id,
        product_id: candidate.product_id,
        usage_page: candidate.usage_page,
        usage: candidate.usage,
        transport: platform.describe(),
        simulated: false,
        ..Default::default()
    };
    let mut policy = SafetyPolicy::default();
    if options.allow_write {
        policy.max_reports_per_second = 400;
    }
    let mut session = AtkSession::new(Box::new(platform), policy, info);
    session.set_timeouts(
        Duration::from_millis(options.timeout_ms),
        Duration::from_millis(options.timeout_ms),
    );
    Ok(session)
}

fn print_json(value: &serde_json::Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into())
    );
}

// ---------------------------------------------------------------------------
// commands
// ---------------------------------------------------------------------------

fn cmd_devices(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let models = load_models(options);
    let (found, error) = atk_hid::discovery::discover(&models);

    if options.json {
        let devices: Vec<serde_json::Value> = found
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "model": entry.model_id,
                    "name": entry.model_name,
                    "vendorId": entry.candidate.vendor_id,
                    "productId": entry.candidate.product_id,
                    "usagePage": entry.candidate.usage_page,
                    "usage": entry.candidate.usage,
                    "product": entry.candidate.product,
                    "manufacturer": entry.candidate.manufacturer,
                    "serial": entry.candidate.serial,
                    "path": entry.candidate.path,
                    "matchedByHint": entry.matched_by_hint,
                    "simulated": false,
                })
            })
            .collect();
        // Provenance: this command describes real enumeration only. It never
        // opens the simulator, so backend is "real" and simulated is false;
        // device_present says whether anything matched. firmware is null
        // because enumeration does not read it (no session is opened).
        let first = found.first();
        print_json(&serde_json::json!({
            "backend": "real",
            "simulated": false,
            "device_present": !found.is_empty(),
            "vid": first.map(|entry| entry.candidate.vendor_id),
            "pid": first.map(|entry| entry.candidate.product_id),
            "firmware": serde_json::Value::Null,
            "hardware": devices,
            "enumerationError": error,
            "simulatedModels": models.iter().filter(|m| m.is_mock()).count(),
        }));
        return Ok(());
    }

    println!("Hardware:");
    if found.is_empty() {
        println!("  none matched.");
        println!(
            "  The board must be plugged in, and ATK HUB must not be holding the\n  \
             configuration collection open."
        );
    }
    for entry in &found {
        println!("  {}", entry.describe());
        if entry.matched_by_hint {
            println!(
                "    ! matched by product string, not a catalogued product id.\n      \
                 Confirm the protocol before writing anything."
            );
        }
    }
    if let Some(error) = error {
        println!("  enumeration error: {error}");
    }
    println!("Simulated:");
    for model in models.iter().filter(|model| model.is_mock()) {
        println!("  {} [{}] — no USB traffic", model.display_name, model.id);
    }
    Ok(())
}

fn cmd_inspect(
    options: &Options,
    model_id: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let models = load_models(options);
    // Explicit --simulator never touches the HID stack (see cmd_light).
    let (found, _error) = if options.simulator {
        (Vec::new(), None)
    } else {
        atk_hid::discovery::discover(&models)
    };
    let found: Vec<_> = found
        .into_iter()
        .filter(|entry| model_id.map(|id| entry.model_id == id).unwrap_or(true))
        .collect();
    let device_present = !found.is_empty();

    // inspect keeps its legacy simulator fallback, but only when neither
    // --require-real nor --simulator overrides it. With --require-real, no
    // device (or a failed open/identify) is an error, never a simulation.
    let choice = backend::select_backend(
        options.require_real,
        options.simulator,
        true,
        &found,
        &models,
    )?;
    let matched_by_hint = match &choice {
        backend::BackendChoice::Real(entry) => {
            if !options.json {
                println!("Opening {} ...", entry.describe());
            }
            entry.matched_by_hint
        }
        backend::BackendChoice::Simulator(model) => {
            if !options.json {
                if device_present {
                    println!("--simulator: using the simulated device [{}] by explicit request.", model.id);
                } else {
                    println!("No matching HID collection was found.");
                    println!(
                        "Falling back to the simulated device [{}]. Every number below describes \
                         the simulator, not hardware.",
                        model.id
                    );
                }
            }
            false
        }
    };
    let mut session = backend::open_backend(
        choice,
        |entry| hardware_session(&entry.candidate, options),
        |model| mock_session(model, options),
    )?;
    session
        .identify()
        .map_err(|error| format!("identification failed: {error}"))?;
    report_session(&mut session, options, matched_by_hint, device_present)?;
    Ok(())
}

fn report_session(
    session: &mut AtkSession,
    options: &Options,
    matched_by_hint: bool,
    device_present: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let status = session.read_status();
    let info = session.info().clone();

    if options.json {
        print_json(&backend::merge_provenance(
            serde_json::json!({
                "session": info,
                "status": status,
                "stats": session.stats(),
                "matchedByHint": matched_by_hint,
            }),
            &info,
            device_present,
        ));
        return Ok(());
    }

    println!("\nTransport: {}", session.transport_description());
    println!(
        "Device:    {} ({:04x}:{:04x}) usage {:04x}:{:04x}",
        info.product.as_deref().unwrap_or("?"),
        info.vendor_id,
        info.product_id,
        info.usage_page,
        info.usage
    );
    if info.simulated {
        println!("!!! SIMULATED — no USB traffic. Nothing here is a hardware measurement.");
    }
    if matched_by_hint {
        println!("!!! matched by product string; the model may be wrong");
    }
    println!("Protocol:  {:?}", status.protocol_version);
    println!("Firmware:  {:?}", status.firmware);
    match &status.travel {
        Some(travel) => println!(
            "Travel:    {:.3}–{:.3} mm, step {:.3}; RT {:.3}–{:.3} mm, step {:.3}",
            travel.travel_min,
            travel.travel_max,
            travel.travel_step,
            travel.rt_min,
            travel.rt_max,
            travel.rt_step
        ),
        None => println!("Travel:    unknown (the board did not answer the travel channel)"),
    }
    match &status.dead_zone {
        Some(zone) => println!(
            "Dead band: top {:.3} mm, bottom {:.3} mm",
            zone.top, zone.bottom
        ),
        None => println!("Dead band: unknown"),
    }
    match &status.report_rate_hz {
        Some(rate) => println!("Polling:   {rate} Hz"),
        None => println!("Polling:   unknown"),
    }
    match &status.sleep_seconds {
        Some(proto::SLEEP_NEVER) => println!("Sleep:     never"),
        Some(seconds) => println!("Sleep:     {seconds} s"),
        None => println!("Sleep:     unknown"),
    }
    match &status.light {
        Some(light) => println!(
            "Lighting:  effect {}, brightness {}, colour #{:02x}{:02x}{:02x}, colorful {}",
            light.effect,
            light.brightness,
            light.color.r,
            light.color.g,
            light.color.b,
            light.colorful
        ),
        None => println!("Lighting:  unknown"),
    }
    if status.failed_reads.is_empty() {
        println!("Reads:     every one answered");
    } else {
        println!("Reads:     {} failed", status.failed_reads.len());
        for failure in &status.failed_reads {
            println!("           - {failure}");
        }
    }
    let stats = session.stats();
    println!(
        "Traffic:   {} written, {} read, {} write failures, {} denials",
        stats.reports_written, stats.reports_read, stats.write_failures, stats.denied
    );
    Ok(())
}

fn cmd_capabilities(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let models = load_models(options);
    if options.json {
        let report: Vec<serde_json::Value> = models
            .iter()
            .map(|model| {
                serde_json::json!({
                    "id": model.id,
                    "name": model.display_name,
                    "simulated": model.is_mock(),
                    "capabilities": model.capability_report(),
                    "pendingVerification": model.pending_verification,
                })
            })
            .collect();
        print_json(&serde_json::json!({ "models": report }));
        return Ok(());
    }

    for model in &models {
        println!(
            "\n{} [{}]{}",
            model.display_name,
            model.id,
            if model.is_mock() { " (simulated)" } else { "" }
        );
        for capability in model.capability_report() {
            println!(
                "  {:<22} {:<44} [{}]",
                capability.id,
                capability.value,
                capability.evidence.label()
            );
        }
        if !model.pending_verification.is_empty() {
            println!("  still to verify:");
            for item in &model.pending_verification {
                println!("    - {item}");
            }
        }
    }
    Ok(())
}

fn cmd_hid_descriptor(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let models = load_models(options);
    let (found, error) = atk_hid::discovery::discover(&models);
    if let Some(error) = error {
        println!("enumeration error: {error}");
    }
    let Some(entry) = found.first() else {
        println!("No matching collection. Nothing to describe.");
        return Ok(());
    };

    let device = atk_hid::win::HidDevice::open(&entry.candidate)?;
    println!("Path: {}", entry.candidate.path);
    println!(
        "VID/PID: {:04x}:{:04x}  version {:04x}",
        entry.candidate.vendor_id, entry.candidate.product_id, entry.candidate.version_number
    );
    println!(
        "Report lengths: in {} out {} feature {}",
        entry.candidate.input_report_len,
        entry.candidate.output_report_len,
        entry.candidate.feature_report_len
    );
    match device.report_descriptor() {
        Ok(descriptor) => {
            println!("Report descriptor ({} bytes):", descriptor.len());
            for (offset, chunk) in descriptor.chunks(16).enumerate() {
                let hex: Vec<String> = chunk.iter().map(|byte| format!("{byte:02x}")).collect();
                println!("  {:04x}  {}", offset * 16, hex.join(" "));
            }
            let collections = atk_hid::win::parse_top_level_collections(&descriptor);
            println!("Top-level collections:");
            for (page, usage) in collections {
                println!("  usage page {page:04x} usage {usage:04x}");
            }
        }
        Err(error) => println!("Could not read the report descriptor: {error}"),
    }
    Ok(())
}

fn cmd_probe(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    // A read-only sweep over vendor collections: one protocol-version request
    // each. No write, no capability guess.
    let candidates = atk_hid::win::enumerate()?;
    let mut tried = 0;
    for candidate in &candidates {
        // Only the verified FUZZY63 V2 configuration collection may receive ATK
        // private-protocol frames: VID 0x373B, PID 0x12A6, usage page 0xFF60 /
        // usage 0x0061, 385-byte input and output reports. Matching on VID alone
        // is not enough — other ATK models need their own verified protocol
        // config, and other vendors (Razer included) are compatibility-test
        // subjects, never probe targets. Skip before any write.
        let verified_fuzzy63_v2 = candidate.vendor_id == 0x373B
            && candidate.product_id == 0x12A6
            && candidate.usage_page == 0xFF60
            && candidate.usage == 0x0061
            && candidate.input_report_len == 385
            && candidate.output_report_len == 385;
        if !verified_fuzzy63_v2 {
            continue;
        }
        tried += 1;
        println!("{} ...", candidate.summary());
        let info = SessionInfo {
            product: candidate.product.clone(),
            vendor_id: candidate.vendor_id,
            product_id: candidate.product_id,
            usage_page: candidate.usage_page,
            usage: candidate.usage,
            transport: candidate.path.clone(),
            ..Default::default()
        };
        let platform = match atk_hid::transport::RealTransport::open(candidate) {
            Ok(platform) => platform,
            Err(error) => {
                println!("  could not open: {error}");
                continue;
            }
        };
        let mut session = AtkSession::new(Box::new(platform), SafetyPolicy::default(), info);
        session.set_timeouts(
            Duration::from_millis(options.timeout_ms),
            Duration::from_millis(options.timeout_ms),
        );
        match session.exchange(&proto::build_get_protocol_version()) {
            Ok(reply) => {
                let version = proto::decode_protocol_version(&reply);
                println!("  answered: protocol version {version}");
                match session.identify() {
                    Ok(()) => println!("  firmware {:?}", session.info().firmware),
                    Err(error) => println!("  firmware read failed: {error}"),
                }
            }
            Err(TransportError::Timeout { .. }) => {
                println!(
                    "  HID output succeeded; no response to unverified VIA protocol query. \
                     Device protocol remains unconfirmed."
                )
            }
            Err(error) => println!("  {error}"),
        }
    }
    if tried == 0 {
        println!("No vendor-defined HID collections were found.");
    }
    Ok(())
}

fn cmd_chroma(options: &Options, positional: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let appid = positional.first().cloned();
    let config = chroma_backend::BroadcastConfig {
        application_id: appid.clone(),
    };

    if let Some(text) = &appid {
        match chroma_backend::broadcast::parse_appid(text) {
            Ok(guid) => println!("AppID parsed: {guid:?}"),
            Err(error) => return Err(error.into()),
        }
    }

    let capability = chroma_backend::capability_with_probe(&config);

    if options.json {
        print_json(&chroma_backend::diagnostics(&config));
        return Ok(());
    }

    println!("Chroma SDK installed:     {}", capability.sdk_installed);
    println!(
        "Connect SDK installed:    {}",
        capability.connect_sdk_installed
    );
    println!("Chroma service running:   {}", capability.service_running);
    println!("A Razer process running:  {}", capability.synapse_running);
    println!("Can write effects:        {}", capability.can_write_effects);
    println!(
        "Can read ChromaLink:      {}",
        capability.can_read_chromalink
    );
    println!(
        "Can read keyboard matrix: {}",
        capability.can_read_keyboard_matrix
    );
    println!("Can read ambient output:  {}", capability.can_read_ambient);
    println!(
        "Best read route:          {}",
        capability.best_route.label()
    );

    println!("\nDLLs inspected:");
    for (path, exists) in &capability.inspected_paths {
        println!("  [{}] {path}", if *exists { "x" } else { " " });
    }

    println!("\nChroma SDK exports:");
    for (name, present) in chroma_backend::sdk::exported_functions() {
        println!("  [{}] {name}", if present { "x" } else { " " });
    }
    println!("Chroma Connect exports:");
    for (name, present) in chroma_backend::broadcast::BroadcastReceiver::probe_exports() {
        println!("  [{}] {name}", if present { "x" } else { " " });
    }

    if let Ok(dump) = chroma_backend::shm::dump_keyboard() {
        println!(
            "
Shared-memory ring:"
        );
        println!(
            "  {} records, head {}, newest slot {}, {} bytes",
            dump.slots.len(),
            dump.head,
            dump.live_slot,
            dump.size
        );
        for slot in dump.slots.iter().take(4) {
            println!(
                "  slot {}: tick {} effect {} static {:06x}",
                slot.index,
                slot.tick,
                slot.effect,
                slot.static_color & 0xFFFFFF
            );
        }
    }

    match chroma_backend::shm::read_keyboard_with_encoding() {
        Ok((matrix, probe, encoding)) => {
            println!("\nShared-memory keyboard read: OK");
            println!(
                "  section {} ({} bytes), newest tick {}, layout {}",
                probe.section_name, probe.section_size, probe.newest_tick, probe.layout
            );
            println!("  fingerprint: {}", probe.fingerprint.describe());
            println!(
                "  top row: {:06x} {:06x} {:06x} ...",
                matrix.to_rgb(0, 0),
                matrix.to_rgb(0, 1),
                matrix.to_rgb(0, 2)
            );
            println!("  colour encoding: {encoding:?}");
            if encoding == chroma_backend::ring::ColourEncoding::Obfuscated {
                println!(
                    "  note: colour fields are XOR-obfuscated per record. Set ATK_CHROMA_KEYSTREAM to a"
                );
                println!(
                    "        512-byte table to decode them; until then these words are ciphertext."
                );
            }
            if matrix.is_uniform() {
                println!("  note: the grid is uniform, so no application is driving it right now");
            }
        }
        Err(error) => {
            println!("\nShared-memory keyboard read: unavailable");
            println!("  reason: {error}");
        }
    }

    println!("\nNotes:");
    for note in &capability.notes {
        println!("  - {note}");
    }
    Ok(())
}

fn cmd_replay(_options: &Options, path: Option<&String>) -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = path else {
        return Err("replay needs a recording file".into());
    };
    let recording = Recording::load(path)?;
    println!(
        "{} entries, {} requests",
        recording.entries.len(),
        recording.requests().count()
    );

    let models = load_models(_options);
    let model = models
        .iter()
        .find(|model| model.is_mock())
        .ok_or("no simulated model")?;
    let mut mock = atk_hid::mock::MockTransport::new(atk_hid::mock::MockConfig {
        latency: Duration::from_micros(_options.mock_latency_us),
        led_count: model.lighting.led_count as usize,
        ..Default::default()
    });

    let report = recording.replay(&mut mock, Duration::from_millis(200));
    println!("Replay: {}", report.summary());

    // Compare against any replies that were themselves recorded.
    let mut compared = 0;
    let mut mismatched = 0;
    let requests: Vec<_> = recording.requests().collect();
    for (index, entry) in requests.iter().enumerate() {
        let Some(reply_entry) = recording
            .entries
            .iter()
            .skip_while(|candidate| candidate.t != entry.t || candidate.dir != "reply")
            .find(|candidate| candidate.dir == "reply")
        else {
            continue;
        };
        let Some((_, actual)) = report.frames.get(index) else {
            continue;
        };
        let Ok(expected) = atk_hid::record::bytes_of_hex(&reply_entry.hex) else {
            continue;
        };
        compared += 1;
        if expected != actual[..expected.len()] {
            mismatched += 1;
        }
    }
    if compared > 0 {
        println!("Compared {compared} recorded replies: {mismatched} differ");
    }
    Ok(())
}

fn cmd_validate(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let models = load_models(options);
    let mut problems = 0;
    for model in &models {
        match model.validate() {
            Ok(()) => println!("{}: valid", model.id),
            Err(error) => {
                problems += 1;
                println!("{}: INVALID — {error}", model.id);
            }
        }
        let assumed = model
            .capability_report()
            .into_iter()
            .filter(|capability| capability.evidence == Evidence::Assumed)
            .count();
        if assumed > 0 {
            println!("  {assumed} capability entries are unverified assumptions");
        }
    }
    if problems > 0 {
        return Err(format!("{problems} definition(s) failed validation").into());
    }
    Ok(())
}

fn cmd_models(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let models = load_models(options);
    for model in &models {
        println!(
            "{:<28} {:<34} {} keys, {} LEDs{}",
            model.id,
            model.display_name,
            model.keys.len(),
            model.lighting.led_count,
            if model.is_mock() { "  (simulated)" } else { "" }
        );
    }
    println!(
        "\nOverride directory: {}",
        device_models::user_device_dir().display()
    );
    Ok(())
}

fn cmd_benchmark(
    options: &Options,
    positional: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    let mock_only = options.mock_only || positional.is_empty();
    if !mock_only {
        return Err("benchmark currently only supports --mock".into());
    }

    let models = load_models(options);
    let model = models
        .iter()
        .find(|model| model.is_mock())
        .ok_or("no simulated model")?;

    let mut settings = Settings::default();
    settings.device.model_id = model.id.clone();
    settings.lighting.target_fps = lighting_engine::TargetFps::Fps60;
    settings.lighting.write_budget = 200;

    let mut bridge = bridge_core::engine::Bridge::new(model.clone(), settings);
    bridge.set_session(Some(mock_session(model, options)));

    let frames = 600usize;
    let mut started = Instant::now();
    let mut sent = 0usize;
    for _ in 0..frames {
        let now = Instant::now();
        if let bridge_core::TickOutcome::Sent { leds } = bridge.tick(now) {
            sent += leds;
        }
        // Let the clock advance so the scheduler sees a real interval.
        std::thread::sleep(Duration::from_micros(500));
    }
    let elapsed = started.elapsed();
    started = Instant::now();
    bridge.refresh_metrics();
    let _ = started;

    let metrics = bridge.status().metrics;
    println!("SIMULATED BENCHMARK — these numbers describe the simulator.");
    println!("  model                {}", model.id);
    println!("  wall time            {:.3} s", elapsed.as_secs_f64());
    println!("  frames produced      {}", metrics.frames);
    println!("  LED writes accepted  {sent}");
    println!("  source sample        {:.3} ms (last)", metrics.source_ms);
    println!("  colour processing    {:.3} ms (last)", metrics.process_ms);
    println!("  mapping              {:.3} ms (last)", metrics.map_ms);
    println!("  write phase          {:.3} ms (last)", metrics.write_ms);
    println!("  bridge latency P95   {:.3} ms", metrics.latency_p95_ms);
    println!(
        "\n  HID cost here is the simulator's configured {:.0} µs/report. It is not a\n  \
         hardware measurement and must not be quoted as one.",
        options.mock_latency_us as f64
    );
    Ok(())
}

fn cmd_key_light(
    options: &Options,
    positional: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    // Read-only: query one key's current colour via getKeyboardValue 0x02 /
    // custom id 0x96 / channel 0x4B. No write is sent, so WriteGate stays locked.
    let key: u8 = positional
        .first()
        .ok_or("key-light needs a key index")?
        .parse()
        .map_err(|_| "the key index must be 0–255")?;

    let models = load_models(options);
    // Explicit --simulator never touches the HID stack: no enumeration, no
    // handles, no frames. device_present is then false = "not detected".
    let (found, _) = if options.simulator {
        (Vec::new(), None)
    } else {
        atk_hid::discovery::discover(&models)
    };
    let device_present = !found.is_empty();
    // Read-only, but still real-only unless --simulator is explicit: a
    // simulator readback must never be mistaken for a hardware baseline.
    let choice = backend::select_backend(
        options.require_real,
        options.simulator,
        false,
        &found,
        &models,
    )?;
    let mut session = backend::open_backend(
        choice,
        |entry| hardware_session(&entry.candidate, options),
        |model| mock_session(model, options),
    )?;
    session.identify()?;
    let color = session.read_key_light(key)?;
    let info = session.info().clone();
    if options.json {
        print_json(&backend::merge_provenance(
            serde_json::json!({
                "key": key,
                "r": color.r, "g": color.g, "b": color.b,
                "color_hex": format!("{:02x}{:02x}{:02x}", color.r, color.g, color.b),
            }),
            &info,
            device_present,
        ));
    } else {
        println!(
            "key {key} = #{:02x}{:02x}{:02x} (read-only; backend: {})",
            color.r,
            color.g,
            color.b,
            if info.simulated { "simulator" } else { "real" }
        );
    }
    Ok(())
}

fn cmd_light(options: &Options, positional: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if !options.allow_write {
        return Err("lighting writes need --allow-write. Nothing was sent.".into());
    }
    let led: u8 = positional
        .first()
        .ok_or("light needs an LED index")?
        .parse()
        .map_err(|_| "the LED index must be 0–255")?;
    let color = parse_color(positional.get(1).ok_or("light needs a colour")?)?;

    let models = load_models(options);
    // Explicit --simulator never touches the HID stack: no enumeration, no
    // handles, no frames. device_present is then false = "not detected".
    let (found, _) = if options.simulator {
        (Vec::new(), None)
    } else {
        atk_hid::discovery::discover(&models)
    };
    let device_present = !found.is_empty();
    // No silent simulator fallback: without a real device this is an error
    // with a non-zero exit. The simulator is reachable only via --simulator.
    let choice = backend::select_backend(
        options.require_real,
        options.simulator,
        false,
        &found,
        &models,
    )?;
    let mut session = backend::open_backend(
        choice,
        |entry| hardware_session(&entry.candidate, options),
        |model| mock_session(model, options),
    )?;
    session.identify()?;
    // Re-verify the open handle's identity and endpoint before the write.
    session.verify_target()?;
    session.write_led(led, color)?;
    let info = session.info().clone();
    if options.json {
        let frame = proto::build_set_key_light(led, color)
            .map(|frame| frame.iter().map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        print_json(&backend::merge_provenance(
            serde_json::json!({
                "led": led,
                "r": color.r, "g": color.g, "b": color.b,
                "color_hex": format!("{:02x}{:02x}{:02x}", color.r, color.g, color.b),
                "write": "accepted",
                "frame": frame,
            }),
            &info,
            device_present,
        ));
    } else if info.simulated {
        println!(
            "simulator accepted LED {led} = #{:02x}{:02x}{:02x} (explicit --simulator; NOT a hardware result)",
            color.r, color.g, color.b
        );
    } else {
        println!(
            "wrote LED {led} = #{:02x}{:02x}{:02x}",
            color.r, color.g, color.b
        );
    }
    Ok(())
}

/// The single-key restore transaction (B-line calibration). Code path only
/// this round: it is exercised against the simulator in tests, and on hardware
/// only after the user authorises the real run.
///
///   atkbridge key-restore [key] [test-colour] --allow-write [--hold-ms N]
///                         [--state-file PATH] [--require-real] [--json]
///
/// Defaults: key 0, test colour 000040, hold 5000 ms (capped), state file
/// `key-restore-state.json` in the working directory.
fn cmd_key_restore(
    options: &Options,
    positional: &[String],
) -> Result<(), Box<dyn std::error::Error>> {
    if !options.allow_write {
        return Err("key-restore writes need --allow-write. Nothing was sent.".into());
    }
    let key: u8 = positional
        .first()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(0);
    let test_color = positional
        .get(1)
        .map(|value| parse_color(value))
        .transpose()?
        .unwrap_or(proto::Rgb::new(0, 0, 0x40));
    let hold = restore::clamp_hold(Duration::from_millis(options.hold_ms));
    let state_path = options
        .state_file
        .clone()
        .unwrap_or_else(|| PathBuf::from("key-restore-state.json"));

    let models = load_models(options);
    // Explicit --simulator never touches the HID stack: no enumeration, no
    // handles, no frames. device_present is then false = "not detected".
    let (found, _) = if options.simulator {
        (Vec::new(), None)
    } else {
        atk_hid::discovery::discover(&models)
    };
    let device_present = !found.is_empty();
    let choice = backend::select_backend(
        options.require_real,
        options.simulator,
        false,
        &found,
        &models,
    )?;
    let mut session = backend::open_backend(
        choice,
        |entry| hardware_session(&entry.candidate, options),
        |model| mock_session(model, options),
    )?;
    session.identify()?;

    // Ctrl+C must trigger the restore, not kill the process mid-test-colour.
    restore::cancel::install();

    let params = restore::RestoreParams {
        key,
        test_color,
        hold,
        state_path,
        device_present,
    };
    let report = restore::run_transaction(
        &mut session,
        &params,
        &restore::cancel::CANCELLED,
        std::thread::sleep,
    );
    let info = session.info().clone();

    if options.json {
        print_json(&backend::merge_provenance(
            serde_json::to_value(&report)?,
            &info,
            device_present,
        ));
    } else {
        println!(
            "key-restore transaction (backend: {})",
            if info.simulated { "simulator" } else { "real" }
        );
        if let Some(original) = report.original_color_hex.as_deref() {
            println!("original key {key} colour: #{original}");
        }
        if report.state_persisted {
            println!("original state persisted to {}", report.state_file);
        }
        if report.write_attempted {
            println!(
                "test write 03 96 4B {key:02x} {:02x} {:02x} {:02x}: {}",
                test_color.r,
                test_color.g,
                test_color.b,
                if report.write_ok { "accepted" } else { "FAILED" }
            );
        }
        println!(
            "Per-key color configuration: {}",
            if report.per_key_config_verified {
                "VERIFIED"
            } else {
                "NOT VERIFIED"
            }
        );
        println!(
            "Physical LED illumination: {} (requires human visual confirmation; \
             the key{key} -> physical-key mapping is not established)",
            report.physical_led_illumination
        );
        if report.cancelled {
            println!("hold cancelled by user; restoring immediately");
        }
        if report.restore_attempted {
            println!(
                "restore write: {}; readback: {}",
                if report.restore_write_ok { "accepted" } else { "FAILED" },
                report
                    .restore_readback_color
                    .map(|c| format!("#{:06x}", c.to_u32()))
                    .unwrap_or_else(|| "unavailable".into())
            );
            println!(
                "board effect unchanged: {}",
                report.board_effect_unchanged
            );
            if report.restore_status == "restored" {
                println!("Restore: COMPLETE (original colour verified by readback)");
            } else {
                println!(
                    "Restore: INCOMPLETE — 恢复未完成: {}",
                    report.errors.join("; ")
                );
            }
        }
        for error in &report.errors {
            eprintln!("  ! {error}");
        }
    }

    if report.fully_ok() {
        Ok(())
    } else {
        Err(format!(
            "key-restore transaction did not close cleanly (restore_status={}); \
             see the report above. Nothing was switched to the simulator.",
            report.restore_status
        )
        .into())
    }
}

fn cmd_glow(options: &Options, positional: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if !options.allow_write {
        return Err("lighting writes need --allow-write. Nothing was sent.".into());
    }
    let color = parse_color(positional.first().ok_or("glow needs a colour")?)?;
    let budget: usize = options.budget.unwrap_or(usize::MAX);

    let models = load_models(options);
    // Explicit --simulator never touches the HID stack: no enumeration, no
    // handles, no frames. device_present is then false = "not detected".
    let (found, _) = if options.simulator {
        (Vec::new(), None)
    } else {
        atk_hid::discovery::discover(&models)
    };
    let device_present = !found.is_empty();
    // glow used to run on the simulator unconditionally. Now the simulator is
    // reached only through --simulator; otherwise a real device is required,
    // and a mid-run disconnect stops the sweep instead of switching backends.
    let choice = backend::select_backend(
        options.require_real,
        options.simulator,
        false,
        &found,
        &models,
    )?;
    let model = match &choice {
        backend::BackendChoice::Real(entry) => models
            .iter()
            .find(|model| model.id == entry.model_id)
            .ok_or("the matched device has no loaded model")?
            .clone(),
        backend::BackendChoice::Simulator(model) => model.clone(),
    };

    let mut session = backend::open_backend(
        choice,
        |entry| hardware_session(&entry.candidate, options),
        |model| mock_session(model, options),
    )?;
    session.identify()?;
    session.verify_target()?;

    // The sweep is driven through the bridge so it exercises the real path:
    // static source, mapper, diff, budget, and the write gate.
    let mut settings = Settings::default();
    settings.device.model_id = model.id.clone();
    settings.source.kind = bridge_core::SourceKind::Static;
    settings.source.static_color = color.to_u32();
    settings.lighting.write_budget = budget.max(1);
    settings.lighting.target_fps = lighting_engine::TargetFps::Fps60;

    let mut bridge = bridge_core::engine::Bridge::new(model.clone(), settings);
    bridge.set_session(Some(session));

    let mut written = 0usize;
    let mut stop_reason: Option<String> = None;
    for _ in 0..200 {
        let now = Instant::now();
        match bridge.tick(now) {
            bridge_core::TickOutcome::Sent { leds } => {
                written += leds;
                if written >= model.lighting.led_count as usize {
                    break;
                }
            }
            bridge_core::TickOutcome::OutputDisabled { reason } => {
                stop_reason = Some(format!("the write gate refused output: {reason}"));
                break;
            }
            bridge_core::TickOutcome::Deferred { reason } => {
                // Includes a mid-run disconnect: stop, never switch backends.
                stop_reason = Some(format!("output stopped: {reason}"));
                break;
            }
            bridge_core::TickOutcome::NoDevice => {
                stop_reason = Some("no device session".into());
                break;
            }
            bridge_core::TickOutcome::Idle => {}
        }
        std::thread::sleep(Duration::from_micros(200));
    }

    let info = bridge
        .status()
        .session
        .unwrap_or_default();
    if options.json {
        print_json(&backend::merge_provenance(
            serde_json::json!({
                "leds_written": written,
                "led_count": model.lighting.led_count,
                "stopped": stop_reason,
            }),
            &info,
            device_present,
        ));
    } else {
        println!(
            "{written} of {} LEDs written ({})",
            model.lighting.led_count,
            if info.simulated { "simulated" } else { "hardware" }
        );
    }
    if let Some(reason) = stop_reason {
        return Err(format!("{reason}. Nothing was written to the simulator as a fallback.").into());
    }
    Ok(())
}

fn parse_color(text: &str) -> Result<proto::Rgb, Box<dyn std::error::Error>> {
    let trimmed = text.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return Err("colour must be six hex digits, e.g. 20a0ff".into());
    }
    let value = u32::from_str_radix(trimmed, 16).map_err(|_| "colour is not valid hex")?;
    Ok(proto::Rgb::from_u32(value))
}

/// Compile-time guard: the CLI never talks to a transport directly, so every
/// write necessarily passes through `AtkSession` and its safety policy.
#[allow(dead_code)]
fn assert_transport_is_object_safe(_transport: &dyn Transport) {}
