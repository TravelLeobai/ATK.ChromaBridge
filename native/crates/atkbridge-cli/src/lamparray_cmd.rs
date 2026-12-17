//! `lamparray` — the Windows LampArray (HID usage page 0x59) surface, read-only.
//!
//! Four subcommands, and not one of them writes:
//!
//! * `list`    every LampArray device Windows can see, one block each
//! * `inspect` geometry and per-lamp capabilities of a single device
//! * `status`  one line: how many, how many keyboards, project device present
//! * `monitor` re-enumerate once a second and report hot-plug changes
//!
//! What this module deliberately cannot do is read a colour. `LampArray` only
//! *writes* colours (`SetColor`, `SetColorsForIndices`, …); WinRT exposes no
//! accessor for the state another controller is currently showing. So an
//! application that reports a colour is reporting the colour it wrote itself,
//! and `monitor` below says so in its own output rather than leaving the
//! reader to assume otherwise.
//!
//! Everything goes through WinRT directly (`windows` 0.101). No PowerShell, no
//! subprocess, no HID handle is opened here, so nothing can change a device's
//! state as a side effect of running a diagnostic.
//!
//! Entry point: [`run`], called as `atkbridge lamparray <command>`.

// The Lead wires `run` into `main.rs`; until then the whole module is unused,
// and a wall of dead-code warnings would be noise rather than a finding.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use windows_future::{AsyncStatus, IAsyncOperation};

use windows::core::{Interface, HSTRING};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Lights::LampArray;
use windows::Foundation::IPropertyValue;

pub const USAGE: &str = "\
lamparray — LampArray (HID usage page 0x59) diagnostics and virtual-device tests

USAGE:
    atkbridge lamparray <command> [argument]

DIAGNOSTIC COMMANDS (read-only):
    list                    every LampArray device Windows can see
    inspect <index|id>      geometry and per-lamp capabilities of one device
    status                  one line: how many, how many keyboards, project device present
    monitor [seconds]       re-enumerate once a second and report hot-plug changes
    driver-snapshot --json  read VHF diagnostics, state and the current virtual frame
    studio-relay            sample calibrated Studio preview to verified virtual VHF for 12 s

M3 TEST COMMANDS (virtual LampArray device ONLY):
    test-pattern            write a deterministic per-lamp RGB pattern
    test-gradient           write a smooth RGB rainbow gradient
    test-animation [--fps N] [--frames N]
                            write a 30-60 fps multi-frame animation
    verify-roundtrip [--json] [--topology 63|126]
                            check foreground, write a pattern, verify VHF and fresh RGB
    verify-roundtrip --mock [--topology 63|126]
                            in-memory RGB check only, no Windows device access

NOTES:
    Diagnostic commands query device properties and never write colours.
    M3 test commands strictly verify Hardware ID, Container ID, Keyboard kind, and
    lamp count (63 or 126) and refuse to touch any other LampArray device.";

/// Lighting and Illumination usage page (HID 1.4, section 16) — 0x59.
pub const LAMPARRAY_USAGE_PAGE: u16 = 89;
/// The `LampArray` usage inside that page.
pub const LAMPARRAY_USAGE_ID: u16 = 1;

/// Interface class GUID Windows assigns to the HID LampArray function. The same
/// GUID `LampArray.GetDeviceSelector()` embeds in its AQS string.
pub const LAMPARRAY_INTERFACE_CLASS_GUID: &str = "4D1E55B2-F16F-11CF-88CB-001111000030";

/// What the project's virtual driver puts in its hardware id, before it grows a
/// properly pinned container GUID. Matched case-insensitively.
pub const PROJECT_VIRTUAL_HARDWARE_HINT: &str = "ATKChromALampArray";
/// How that device is expected to look in a device path, for messages.
pub const PROJECT_VIRTUAL_DISPLAY: &str = r"ROOT\ATKChromaLampArray";

/// Container id written by the driver INF ().
///
/// Checking it as well as the hardware id means the CLI still recognises this
/// project's device if the hardware id is ever renamed, and lets `status` say
/// "present but renamed" instead of a misleading "not found".
pub const PROJECT_VIRTUAL_CONTAINER: &str = "f3a2c7d1-5b84-4e96-8c27-6d1f9a3b5e02";
/// The container id property, used to group a device's interfaces.
const CONTAINER_ID_PROPERTY: &str = "System.Devices.ContainerId";
/// `LampArrayKind::Keyboard`. Spelled as a literal so the module does not need
/// the enum import for one constant.
pub(crate) const KIND_KEYBOARD: i32 = 1;
/// How many lamps `inspect` describes one by one.
const DETAIL_LAMP_LIMIT: i32 = 8;
const DEFAULT_MONITOR_SECONDS: u64 = 10;
const MAX_MONITOR_SECONDS: u64 = 3600;

/// Printed by `monitor` before the first sample. It is the whole point of the
/// subcommand being read-only, so it is a constant rather than an afterthought.
const MONITOR_NOTICE: &str = "\
monitor — read-only. Once a second this re-enumerates the LampArray devices and
          reports how many there are and whether their instance ids changed.
          No colour is read, and none can be: the LampArray API only writes
          colours, so 'unchanged' below describes the device list, never the
          lighting state.";

// ---------------------------------------------------------------------------
// entry point
// ---------------------------------------------------------------------------

/// `atkbridge lamparray …` — dispatch on the first argument.
///
/// Returns `Err(String)` with a message fit to print; the caller decides whether
/// that becomes a non-zero exit. Nothing in here panics on a WinRT failure.
pub fn run(args: &[String]) -> Result<(), String> {
    run_with_options(args, crate::lamparray_test_cmd::TestOptions::default())
}

/// `atkbridge lamparray …` with pre-parsed top-level CLI options (`--mock`, `--json`, `--frames`).
pub fn run_with_options(
    args: &[String],
    test_options: crate::lamparray_test_cmd::TestOptions,
) -> Result<(), String> {
    let Some(command) = args.first() else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    match command.as_str() {
        "list" | "ls" => command_list(),
        "inspect" | "info" => command_inspect(rest),
        "status" => command_status(),
        "monitor" => command_monitor(rest),
        "studio-relay" if rest.is_empty() && !test_options.mock => {
            crate::lamparray_test_cmd::studio::relay()
        }
        "driver-snapshot" if rest.is_empty() && !test_options.mock => {
            crate::lamparray_test_cmd::driver_snapshot()
        }
        "driver-snapshot" => {
            Err("usage: atkbridge lamparray driver-snapshot --json (real driver only)".into())
        }
        "test-pattern" | "test-gradient" | "test-animation" | "verify-roundtrip" => {
            crate::lamparray_test_cmd::run_subcommand(command.as_str(), rest, test_options)
        }
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown lamparray subcommand `{other}`\n\n{USAGE}")),
    }
}

// ---------------------------------------------------------------------------
// data
// ---------------------------------------------------------------------------

/// One LampArray device, as much as can be read without opening it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceSummary {
    /// PnP device interface path, e.g.
    /// `\\?\HID#VID_1532&PID_02A7&MI_04#…#{4d1e55b2-…}`.
    pub instance_id: String,
    /// `System.Devices.ContainerId`, lower-case dashed, when Windows reports one.
    pub container_id: Option<String>,
    /// Friendly name Windows has for the interface, often empty.
    pub name: String,
    /// `VID_…&PID_…&MI_…` for USB devices, `ROOT\…` for root-enumerated ones.
    pub hardware_id: Option<String>,
    /// `LampArrayKind` as a name, so nobody has to remember that 1 means keyboard.
    pub kind: String,
    /// The same value raw, for scripts.
    pub kind_raw: i32,
    pub lamp_count: i32,
    /// `MinUpdateInterval` in milliseconds (WinRT reports 100 ns ticks).
    pub min_update_interval_ms: f64,
    /// True when this looks like the project's own virtual device.
    pub is_project_virtual: bool,
    /// First WinRT failure met while reading this device, if any. Kept rather
    /// than returned, so one unreadable device cannot hide the others.
    pub error: Option<String>,
}

/// The parts of a device interface path worth reading out by hand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IdParts {
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    /// USB interface number, `MI_xx` in the path.
    pub mi: Option<u16>,
    /// The trailing `{…}` interface class GUID, lower-case.
    pub interface_guid: Option<String>,
}

/// One lamp's static description.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LampSummary {
    pub index: i32,
    /// Millimetres. See [`position_mm`] for why these are not the micrometres
    /// the documentation talks about.
    pub x_mm: f32,
    pub y_mm: f32,
    pub z_mm: f32,
    /// Raw `LampPurposes` bit set.
    pub purposes: u32,
    pub purposes_label: String,
    pub red_levels: i32,
    pub green_levels: i32,
    pub blue_levels: i32,
    pub gain_levels: i32,
}

/// Everything `inspect` prints for one device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceDetail {
    pub summary: DeviceSummary,
    /// Millimetres; the space the lamps occupy.
    pub bounding_box_mm: Option<(f32, f32, f32)>,
    pub is_connected: Option<bool>,
    pub is_enabled: Option<bool>,
    pub supports_virtual_keys: Option<bool>,
    pub brightness_level: Option<f64>,
    pub hardware_vendor_id: Option<u16>,
    pub hardware_product_id: Option<u16>,
    pub hardware_version: Option<u16>,
    pub lamps: Vec<LampSummary>,
}

/// The instance ids at one moment, for hot-plug comparison.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    ids: BTreeSet<String>,
}

impl Snapshot {
    /// Take a sample. Enumeration errors surface as text, never as a panic.
    pub fn take() -> Result<Self, String> {
        let ids = enumerate_devices()?
            .into_iter()
            .map(|device| device.instance_id)
            .filter(|id| !id.is_empty())
            .collect();
        Ok(Self { ids })
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// `(appeared, disappeared)` between the earlier sample and `newer`.
    pub fn diff(&self, newer: &Self) -> (Vec<String>, Vec<String>) {
        let added = newer.ids.difference(&self.ids).cloned().collect();
        let removed = self.ids.difference(&newer.ids).cloned().collect();
        (added, removed)
    }
}

// ---------------------------------------------------------------------------
// enumeration
// ---------------------------------------------------------------------------

/// The AQS string for a LampArray query.
///
/// Byte for byte what `LampArray.GetDeviceSelector()` returns (checked against
/// it on the machine that has the keyboard): the LampArray interface class,
/// enabled interfaces only, HID usage page 0x59 and usage 1.
///
/// The operators are spelled `:=`, not `=`. A property name followed straight by
/// `=` is not AQS: the parser then treats the rest as free text and the query
/// dies with `E_INVALIDARG` — reported, confusingly, as "Full text search is not
/// supported".
pub fn selector_text(usage_page: u16, usage_id: u16) -> String {
    format!(
        "System.Devices.InterfaceClassGuid:=\"{{{LAMPARRAY_INTERFACE_CLASS_GUID}}}\" \
         AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True \
         AND System.DeviceInterface.Hid.UsagePage:={usage_page} \
         AND System.DeviceInterface.Hid.UsageId:={usage_id}"
    )
}

/// Enumerate every LampArray device Windows will admit to.
///
/// One round of `DeviceInformation.FindAll`, then one `LampArray.FromIdAsync`
/// per result to read the lamp facts. Read-only throughout: nothing here can
/// change a device's state.
pub fn enumerate_devices() -> Result<Vec<DeviceSummary>, String> {
    let mut devices = enumerate_interfaces()?;
    for summary in &mut devices {
        let mut problems = summary.error.take().into_iter().collect::<Vec<_>>();
        match fetch_device(&summary.instance_id) {
            Ok(array) => read_array_properties(summary, &array, &mut problems),
            Err(error) => problems.push(error),
        }
        if !problems.is_empty() {
            summary.error = Some(problems.join("; "));
        }
        if summary.kind.is_empty() {
            summary.kind = "unknown".into();
        }
    }
    Ok(devices)
}

/// PnP metadata only. Writers can reject physical devices and ambiguous
/// containers before activating any WinRT LampArray.
pub(crate) fn enumerate_interfaces() -> Result<Vec<DeviceSummary>, String> {
    ensure_winrt();
    let selector = HSTRING::from(selector_text(LAMPARRAY_USAGE_PAGE, LAMPARRAY_USAGE_ID));
    let query = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .map_err(|error| format!("cannot start the LampArray device query: {error}"))?;
    let collection = await_lighting_op(&query, "FindAllAsync", Duration::from_secs(10), || Ok(()))?;

    let count = collection
        .Size()
        .map_err(|error| format!("cannot read the LampArray result count: {error}"))?;
    let mut devices = Vec::with_capacity(count as usize);
    for index in 0..count {
        match collection.GetAt(index) {
            Ok(info) => devices.push(interface_summary(&info)),
            Err(error) => {
                return Err(format!(
                    "cannot read LampArray device {index} of {count}: {error}"
                ))
            }
        }
    }
    Ok(devices)
}

/// Read one device's lamps.
pub fn inspect_device(instance_id: &str) -> Result<DeviceDetail, String> {
    let array = fetch_device(instance_id)?;
    let mut detail = DeviceDetail {
        summary: DeviceSummary {
            instance_id: instance_id.to_string(),
            hardware_id: hardware_id_of(instance_id),
            // The container id is read further down this function; until then
            // only the hardware id is available, so this is a first pass.
            is_project_virtual: is_project_virtual_device(instance_id, None, None),
            ..Default::default()
        },
        ..Default::default()
    };

    detail.summary.lamp_count = reading(array.LampCount(), "cannot read the lamp count")?;
    let kind = reading(array.LampArrayKind(), "cannot read the lamp array kind")?;
    detail.summary.kind_raw = kind.0;
    detail.summary.kind = kind_label(kind.0).to_string();
    let interval = reading(
        array.MinUpdateInterval(),
        "cannot read the minimum update interval",
    )?;
    detail.summary.min_update_interval_ms = timespan_ms(interval.duration);

    // From here on the fields are informative rather than load-bearing: a
    // driver that omits one should not stop the report.
    detail.bounding_box_mm = match array.BoundingBox() {
        Ok(size) => Some((
            position_mm(size.x),
            position_mm(size.y),
            position_mm(size.z),
        )),
        Err(_) => None,
    };
    detail.is_connected = array.IsConnected().ok();
    detail.is_enabled = array.IsEnabled().ok();
    detail.supports_virtual_keys = array.SupportsVirtualKeys().ok();
    detail.brightness_level = array.BrightnessLevel().ok();
    detail.hardware_vendor_id = array.HardwareVendorId().ok();
    detail.hardware_product_id = array.HardwareProductId().ok();
    detail.hardware_version = array.HardwareVersion().ok();

    let shown = detail.summary.lamp_count.clamp(0, DETAIL_LAMP_LIMIT);
    for index in 0..shown {
        let info = reading(
            array.GetLampInfo(index),
            &format!("cannot read lamp {index}"),
        )?;
        let position = reading(
            info.Position(),
            &format!("lamp {index} reports no position"),
        )?;
        let purposes = reading(
            info.Purposes(),
            &format!("lamp {index} reports no purposes"),
        )?
        .0;
        detail.lamps.push(LampSummary {
            index: reading(info.Index(), &format!("lamp {index} reports no index"))?,
            x_mm: position_mm(position.x),
            y_mm: position_mm(position.y),
            z_mm: position_mm(position.z),
            purposes,
            purposes_label: describe_purposes(purposes),
            red_levels: reading(
                info.RedLevelCount(),
                &format!("lamp {index} reports no red level count"),
            )?,
            green_levels: reading(
                info.GreenLevelCount(),
                &format!("lamp {index} reports no green level count"),
            )?,
            blue_levels: reading(
                info.BlueLevelCount(),
                &format!("lamp {index} reports no blue level count"),
            )?,
            gain_levels: reading(
                info.GainLevelCount(),
                &format!("lamp {index} reports no gain level count"),
            )?,
        });
    }
    Ok(detail)
}

/// `LampArray.FromIdAsync` — the only way from a device path to a live object.
pub(crate) fn fetch_device(instance_id: &str) -> Result<LampArray, String> {
    fetch_device_with_pump(instance_id, || Ok(()))
}

/// An unavailable session can leave a lighting request pending for minutes.
/// Keep servicing the writer's window and stop waiting on close or timeout.
fn await_lighting_op<T: windows::core::RuntimeType>(
    op: &IAsyncOperation<T>,
    name: &str,
    timeout: Duration,
    mut pump: impl FnMut() -> Result<(), String>,
) -> Result<T, String> {
    let start = Instant::now();
    loop {
        if let Err(error) = pump() {
            let _ = op.Cancel();
            return Err(error);
        }
        let status = op
            .Status()
            .map_err(|e| format!("{name} status failed: {e}"))?;
        if status != AsyncStatus::Started {
            return op
                .GetResults()
                .map_err(|e| format!("{name} failed ({status:?}): {e}"));
        }
        if start.elapsed() >= timeout {
            let _ = op.Cancel();
            return Err(format!(
                "{name} timed out after {} ms, status=Started",
                start.elapsed().as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn fetch_device_with_pump(
    instance_id: &str,
    pump: impl FnMut() -> Result<(), String>,
) -> Result<LampArray, String> {
    if instance_id.is_empty() {
        return Err("this entry has no instance id, so it cannot be opened".into());
    }
    let id = HSTRING::from(instance_id);
    let op = LampArray::FromIdAsync(&id)
        .map_err(|error| format!("LampArray.FromIdAsync failed for {instance_id}: {error}"))?;
    await_lighting_op(&op, "LampArray.FromIdAsync", Duration::from_secs(12), pump)
        .map_err(|error| format!("{error} for {instance_id}"))
}

fn interface_summary(info: &DeviceInformation) -> DeviceSummary {
    let mut summary = DeviceSummary::default();
    let mut problems: Vec<String> = Vec::new();

    match info.Id() {
        Ok(id) => summary.instance_id = id.to_string_lossy(),
        Err(error) => problems.push(format!("instance id: {error}")),
    }
    match info.Name() {
        Ok(name) => summary.name = name.to_string_lossy(),
        Err(error) => problems.push(format!("name: {error}")),
    }
    match container_id_of(info) {
        Ok(value) => summary.container_id = value,
        Err(error) => problems.push(format!("container id: {error}")),
    }
    summary.hardware_id = hardware_id_of(&summary.instance_id);
    summary.is_project_virtual = is_project_virtual_device(
        &summary.instance_id,
        summary.container_id.as_deref(),
        Some(PROJECT_VIRTUAL_CONTAINER),
    );

    if !problems.is_empty() {
        summary.error = Some(problems.join("; "));
    }
    summary
}

pub(crate) fn read_array_properties(
    summary: &mut DeviceSummary,
    array: &LampArray,
    problems: &mut Vec<String>,
) {
    match array.LampCount() {
        Ok(count) => summary.lamp_count = count,
        Err(error) => problems.push(format!("lamp count: {error}")),
    }
    match array.LampArrayKind() {
        Ok(kind) => {
            summary.kind_raw = kind.0;
            summary.kind = kind_label(kind.0).to_string();
        }
        Err(error) => problems.push(format!("kind: {error}")),
    }
    match array.MinUpdateInterval() {
        Ok(interval) => summary.min_update_interval_ms = timespan_ms(interval.duration),
        Err(error) => problems.push(format!("minimum update interval: {error}")),
    }
}

/// `System.Devices.ContainerId`, or `Ok(None)` when the device has none.
fn container_id_of(info: &DeviceInformation) -> Result<Option<String>, String> {
    let properties = info
        .Properties()
        .map_err(|error| format!("properties unavailable: {error}"))?;
    let key = HSTRING::from(CONTAINER_ID_PROPERTY);
    let value = match properties.Lookup(&key) {
        Ok(value) => value,
        // Absent is not an error: root-enumerated and virtual devices may have
        // no container, and the caller only needs to know that.
        Err(_) => return Ok(None),
    };
    let property = value
        .cast::<IPropertyValue>()
        .map_err(|error| format!("not a property value: {error}"))?;
    let guid = property
        .GetGuid()
        .map_err(|error| format!("not a GUID: {error}"))?;
    Ok(Some(format_guid(&guid)))
}

/// WinRT refuses activation before COM exists on the thread. `main` does not
/// initialise it, and neither does the host, so it happens here.
///
/// Idempotent: a second call reports an error that means "already done".
fn ensure_winrt() {
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    // SAFETY: no arguments, no out-parameters.
    if let Err(_error) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        // RPC_E_CHANGED_MODE means the thread already sits in a single-threaded
        // apartment. WinRT still works there, so this is not worth failing over.
    }
}

// ---------------------------------------------------------------------------
// pure helpers (unit tested below)
// ---------------------------------------------------------------------------

/// A GUID in the form Windows prints device ids with: lower case, dashed.
pub fn format_guid(guid: &windows::core::GUID) -> String {
    let tail = guid.data4;
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        tail[0],
        tail[1],
        tail[2],
        tail[3],
        tail[4],
        tail[5],
        tail[6],
        tail[7]
    )
}

/// WinRT `TimeSpan` ticks (100 ns) to milliseconds.
pub fn timespan_ms(ticks: i64) -> f64 {
    ticks as f64 / 10_000.0
}

/// A lamp coordinate as millimetres.
///
/// The documentation for `LampArray.BoundingBox` and `LampInfo.Position` says
/// micrometres; the projection does not. Measured on the Razer Huntsman V3 Pro
/// TKL: the bounding box comes back as `0.36212 × 0.1406 × 0.03684`, which is
/// that keyboard in metres (362 × 141 × 37 mm), and lamp pitch reads 0.019 —
/// 19 mm, the standard key pitch. So the values are scaled by 1e6 from the HID
/// descriptor's micrometres, and this is the one factor that depends on it.
pub fn position_mm(winrt_units: f32) -> f32 {
    winrt_units * 1000.0
}

/// `LampArrayKind` to a name, so the numbers in the API stay out of the output.
pub fn kind_label(kind: i32) -> &'static str {
    match kind {
        0 => "Undefined",
        1 => "Keyboard",
        2 => "Mouse",
        3 => "GameController",
        4 => "Peripheral",
        5 => "Scene",
        6 => "Notification",
        7 => "Chassis",
        8 => "Wearable",
        9 => "Furniture",
        10 => "Art",
        11 => "Headset",
        12 => "Microphone",
        13 => "Speaker",
        _ => "Undefined",
    }
}

/// `LampPurposes` bits to `Control|Illumination` style text.
pub fn describe_purposes(purposes: u32) -> String {
    const NAMES: [(u32, &str); 6] = [
        (1, "Control"),
        (2, "Accent"),
        (4, "Branding"),
        (8, "Status"),
        (16, "Illumination"),
        (32, "Presentation"),
    ];
    if purposes == 0 {
        return "Undefined".into();
    }
    let mut labels: Vec<&str> = Vec::new();
    for (bit, name) in NAMES {
        if purposes & bit != 0 {
            labels.push(name);
        }
    }
    if labels.is_empty() {
        // A purpose bit this build of the API does not name. Show the number
        // rather than pretending the set is empty.
        return format!("0x{purposes:04x}");
    }
    labels.join("|")
}

/// Pull `VID_`, `PID_`, `MI_` and the trailing interface class GUID out of a
/// device interface path.
pub fn parse_instance_id(id: &str) -> IdParts {
    let mut parts = IdParts::default();
    for token in id.split(['#', '&', '\\', '{', '}']) {
        let folded = token.to_ascii_uppercase();
        if let Some(hex) = folded.strip_prefix("VID_") {
            parts.vendor_id = u16::from_str_radix(hex, 16).ok();
        } else if let Some(hex) = folded.strip_prefix("PID_") {
            parts.product_id = u16::from_str_radix(hex, 16).ok();
        } else if let Some(hex) = folded.strip_prefix("MI_") {
            parts.mi = u16::from_str_radix(hex, 16).ok();
        }
    }
    if let (Some(start), Some(end)) = (id.rfind('{'), id.rfind('}')) {
        if end > start + 1 {
            parts.interface_guid = Some(id[start + 1..end].to_ascii_lowercase());
        }
    }
    parts
}

/// The hardware id a HID path implies, or the two leading path segments for a
/// root-enumerated device (`ROOT\ATKChromaLampArray\0000`).
pub fn hardware_id_of(id: &str) -> Option<String> {
    let parts = parse_instance_id(id);
    if let (Some(vid), Some(pid)) = (parts.vendor_id, parts.product_id) {
        return Some(match parts.mi {
            Some(mi) => format!("VID_{vid:04X}&PID_{pid:04X}&MI_{mi:02X}"),
            None => format!("VID_{vid:04X}&PID_{pid:04X}"),
        });
    }
    // `\\?\HID#…` without a vendor id is not something the driver side models.
    if id.starts_with(r"\\?\") {
        return None;
    }
    let mut segments = id.split('\\').filter(|segment| !segment.is_empty());
    match (segments.next(), segments.next()) {
        (Some(prefix), Some(name)) => Some(format!("{prefix}\\{name}")),
        _ => None,
    }
}

/// Is this the project's own virtual LampArray?
///
/// Two independent signals, because the driver may be rebuilt with a pinned
/// container GUID at any time: the hardware id prefix `ROOT\ATKChromaLampArray`
/// (`#` accepted, case-insensitive), or an exact container-GUID match when the
/// caller knows the pinned GUID.
pub fn is_project_virtual_device(
    instance_id: &str,
    container_id: Option<&str>,
    known_container_id: Option<&str>,
) -> bool {
    if let (Some(observed), Some(known)) = (container_id, known_container_id) {
        if !known.is_empty() && observed.eq_ignore_ascii_case(known) {
            return true;
        }
    }
    let folded = instance_id.to_ascii_uppercase().replace('#', "\\");
    folded.contains("ROOT") && folded.contains(&PROJECT_VIRTUAL_HARDWARE_HINT.to_ascii_uppercase())
}

fn reading<T>(result: windows::core::Result<T>, what: &str) -> Result<T, String> {
    result.map_err(|error| format!("{what}: {error}"))
}

/// Resolve `inspect`'s argument: a decimal index from `list`, or a
/// case-insensitive fragment of the instance id.
fn resolve<'a>(devices: &'a [DeviceSummary], selector: &str) -> Result<&'a DeviceSummary, String> {
    if devices.is_empty() {
        return Err("no LampArray devices were found, so there is nothing to inspect".into());
    }
    if let Ok(index) = selector.parse::<usize>() {
        return devices.get(index).ok_or_else(|| {
            format!(
                "index {index} is out of range: `list` shows {} device(s), so 0-{}",
                devices.len(),
                devices.len().saturating_sub(1)
            )
        });
    }
    let needle = selector.to_ascii_lowercase();
    let matching: Vec<usize> = devices
        .iter()
        .enumerate()
        .filter(|(_, device)| device.instance_id.to_ascii_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect();
    match matching.len() {
        0 => Err(format!(
            "no instance id contains `{selector}`; `list` shows {} device(s)",
            devices.len()
        )),
        1 => Ok(&devices[matching[0]]),
        _ => {
            let mut message = format!(
                "`{selector}` matches {} devices; pass an index instead:",
                matching.len()
            );
            for index in matching {
                message.push_str(&format!("\n  [{index}] {}", devices[index].instance_id));
            }
            Err(message)
        }
    }
}

// ---------------------------------------------------------------------------
// subcommands
// ---------------------------------------------------------------------------

fn command_list() -> Result<(), String> {
    let devices = enumerate_devices()?;
    if devices.is_empty() {
        println!("No LampArray devices were found.");
        println!(
            "Windows was asked for: {}",
            selector_text(LAMPARRAY_USAGE_PAGE, LAMPARRAY_USAGE_ID)
        );
        println!(
            "An attached lamp device only appears here if its HID function reports \n\
             usage page 89 / usage 1 and the interface is enabled."
        );
        return Ok(());
    }

    println!("{} LampArray device(s):", devices.len());
    for (index, device) in devices.iter().enumerate() {
        println!(
            "\n[{index}] {} — {}, {} lamp(s), {}",
            if device.name.is_empty() {
                "(no name reported)"
            } else {
                device.name.as_str()
            },
            device.kind,
            device.lamp_count,
            format_interval(device.min_update_interval_ms)
        );
        println!("    instance   {}", device.instance_id);
        match &device.container_id {
            Some(container) => println!("    container  {container}"),
            None => println!("    container  (not reported)"),
        }
        if let Some(hardware) = &device.hardware_id {
            println!("    hardware   {hardware}");
        }
        if device.is_project_virtual {
            println!("    note       this is the project's virtual LampArray");
        }
        if let Some(error) = &device.error {
            println!("    error      {error}");
        }
    }
    Ok(())
}

fn command_inspect(args: &[String]) -> Result<(), String> {
    let Some(selector) = args.first() else {
        return Err("inspect needs an index (from `list`) or a fragment of the instance id".into());
    };

    let devices = enumerate_devices()?;
    let chosen = resolve(&devices, selector)?.clone();
    let detail = inspect_device(&chosen.instance_id)?;

    println!(
        "LampArray {}",
        if chosen.name.is_empty() {
            "(no name)"
        } else {
            &chosen.name
        }
    );
    println!("  instance id       : {}", detail.summary.instance_id);
    if let Some(hardware) = &detail.summary.hardware_id {
        println!("  hardware id       : {hardware}");
    }
    match &chosen.container_id {
        Some(container) => println!("  container id      : {container}"),
        None => println!("  container id      : (not reported)"),
    }
    println!(
        "  kind              : {} ({})",
        detail.summary.kind, detail.summary.kind_raw
    );
    println!("  lamps             : {}", detail.summary.lamp_count);
    match detail.bounding_box_mm {
        Some((x, y, z)) => println!("  bounding box      : {x:.1} x {y:.1} x {z:.1} mm"),
        None => println!("  bounding box      : not reported"),
    }
    println!(
        "  min update        : {}",
        format_interval(detail.summary.min_update_interval_ms)
    );
    match (
        detail.hardware_vendor_id,
        detail.hardware_product_id,
        detail.hardware_version,
    ) {
        (Some(vid), Some(pid), version) => println!(
            "  hardware          : {:04x}:{:04x}{}",
            vid,
            pid,
            version
                .map(|value| format!("  version {value:04x}"))
                .unwrap_or_default()
        ),
        _ => println!("  hardware          : not reported"),
    }
    println!(
        "  connected/enabled : {}/{}",
        yes_no(detail.is_connected),
        yes_no(detail.is_enabled)
    );
    println!(
        "  virtual keys      : {}",
        yes_no(detail.supports_virtual_keys)
    );
    match detail.brightness_level {
        Some(level) => println!("  brightness level  : {level:.3}"),
        None => println!("  brightness level  : not reported"),
    }
    if detail.summary.is_project_virtual {
        println!("  note              : this is the project's virtual LampArray");
    }

    if detail.lamps.is_empty() {
        println!("\n  no lamp details were readable");
    } else {
        println!(
            "\n  first {} of {} lamps:",
            detail.lamps.len(),
            detail.summary.lamp_count
        );
        println!(
            "    {:>3} {:>9} {:>9} {:>9}  {:<32} {:>4} {:>4} {:>4} {:>5}",
            "idx", "x mm", "y mm", "z mm", "purposes", "R", "G", "B", "gain"
        );
        for lamp in &detail.lamps {
            println!(
                "    {:>3} {:>9.2} {:>9.2} {:>9.2}  {:<32} {:>4} {:>4} {:>4} {:>5}",
                lamp.index,
                lamp.x_mm,
                lamp.y_mm,
                lamp.z_mm,
                lamp.purposes_label,
                lamp.red_levels,
                lamp.green_levels,
                lamp.blue_levels,
                lamp.gain_levels
            );
        }
        println!(
            "    (positions are millimetres: WinRT returns these scaled ×1000, so the\n     \
             documented micrometres arrive as metres; see `position_mm`)"
        );
    }

    // Said once, where a reader would otherwise look for it, rather than left
    // as a hole in the table.
    println!(
        "\n  input binding     : not exposed — WinRT's LampInfo has no input-binding\n\
         \x20                   field. The byte exists only in the HID report descriptor\n\
         \x20                   of the lamp collection; `atkbridge hid-descriptor` dumps\n\
         \x20                   that descriptor as hex."
    );
    Ok(())
}

fn command_status() -> Result<(), String> {
    let devices = enumerate_devices()?;
    let keyboards = devices
        .iter()
        .filter(|device| device.kind_raw == KIND_KEYBOARD)
        .count();
    let project: Vec<&DeviceSummary> = devices
        .iter()
        .filter(|device| device.is_project_virtual)
        .collect();
    let presence = if project.is_empty() {
        format!("{PROJECT_VIRTUAL_DISPLAY} not found")
    } else {
        let ids: Vec<&str> = project
            .iter()
            .map(|device| device.instance_id.as_str())
            .collect();
        format!("{PROJECT_VIRTUAL_DISPLAY} present as {}", ids.join(", "))
    };
    println!(
        "LampArray devices: {} total, {} of kind Keyboard; {presence}.",
        devices.len(),
        keyboards
    );
    for device in &devices {
        if let Some(error) = &device.error {
            println!(
                "  note: {} could not be read completely: {error}",
                device.instance_id
            );
        }
    }
    Ok(())
}

fn command_monitor(args: &[String]) -> Result<(), String> {
    let seconds = match args.first() {
        None => DEFAULT_MONITOR_SECONDS,
        Some(text) => text
            .parse::<u64>()
            .map_err(|_| format!("`{text}` is not a whole number of seconds"))?,
    };
    if seconds == 0 || seconds > MAX_MONITOR_SECONDS {
        return Err(format!("monitor takes 1-{MAX_MONITOR_SECONDS} seconds"));
    }

    println!("{MONITOR_NOTICE}\n");
    let mut previous: Option<Snapshot> = None;
    for second in 0..seconds {
        let snapshot = match Snapshot::take() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                // A failed sample is a finding, not a reason to stop watching.
                println!("[{second:>3}s] enumeration failed: {error}");
                previous = None;
                if second + 1 < seconds {
                    std::thread::sleep(Duration::from_secs(1));
                }
                continue;
            }
        };

        match &previous {
            None => println!("[{second:>3}s] {} device(s), first sample", snapshot.len()),
            Some(before) => {
                let (added, removed) = before.diff(&snapshot);
                if added.is_empty() && removed.is_empty() {
                    println!(
                        "[{second:>3}s] {} device(s), instance ids unchanged",
                        snapshot.len()
                    );
                } else {
                    println!("[{second:>3}s] {} device(s), CHANGED", snapshot.len());
                    for id in &added {
                        println!("        + {id}");
                    }
                    for id in &removed {
                        println!("        - {id}");
                    }
                }
            }
        }
        previous = Some(snapshot);
        if second + 1 < seconds {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    println!("\nColours were not read and cannot be: see the note above.");
    Ok(())
}

fn format_interval(ms: f64) -> String {
    if ms <= 0.0 {
        "not reported".to_string()
    } else {
        format!("{ms:.3} ms per update")
    }
}

fn yes_no(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winrt_wait_pumps_the_window_and_can_abort_an_unfinished_open() {
        use windows_future::IAsyncOperation;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let op = IAsyncOperation::<i32>::spawn(move || {
            let _ = rx.recv_timeout(Duration::from_secs(2));
            Ok(99)
        });
        let mut calls = 0;
        let result = await_lighting_op(&op, "FromIdAsync", Duration::from_secs(1), || {
            calls += 1;
            if calls >= 2 {
                Err("window closed".into())
            } else {
                Ok(())
            }
        });
        drop(tx);
        assert_eq!(result.unwrap_err(), "window closed");
        assert_eq!(calls, 2);
    }

    #[test]
    fn winrt_deadline_stops_a_pending_operation_but_keeps_ready_results_and_errors() {
        use windows_future::IAsyncOperation;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let pending = IAsyncOperation::<i32>::spawn(move || {
            let _ = rx.recv_timeout(Duration::from_secs(2));
            Ok(12)
        });
        let err =
            await_lighting_op(&pending, "FromIdAsync", Duration::ZERO, || Ok(())).unwrap_err();
        drop(tx);
        assert!(
            err.contains("FromIdAsync") && err.contains("timed out"),
            "{err}"
        );
        let ready = IAsyncOperation::<i32>::ready(Ok(78));
        assert_eq!(
            await_lighting_op(&ready, "open", Duration::ZERO, || Ok(())).unwrap(),
            78
        );
        let failed = IAsyncOperation::<i32>::ready(Err(windows::core::Error::from_hresult(
            windows::core::HRESULT(0x80070005u32 as i32),
        )));
        assert!(await_lighting_op(&failed, "open", Duration::from_secs(1), || Ok(())).is_err());
    }

    const HUNTSMAN: &str =
        r"\\?\HID#VID_1532&PID_02A7&MI_04#8&2b1c2d3e&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";

    fn summary(id: &str, kind_raw: i32) -> DeviceSummary {
        DeviceSummary {
            instance_id: id.to_string(),
            hardware_id: hardware_id_of(id),
            kind: kind_label(kind_raw).to_string(),
            kind_raw,
            lamp_count: 86,
            min_update_interval_ms: 33.333,
            ..Default::default()
        }
    }

    #[test]
    fn selector_names_the_lamp_interface_class_and_usage() {
        let selector = selector_text(LAMPARRAY_USAGE_PAGE, LAMPARRAY_USAGE_ID);
        assert!(selector.contains(r#"{4D1E55B2-F16F-11CF-88CB-001111000030}"#));
        assert!(selector.contains("System.Devices.InterfaceClassGuid:=\"{"));
        assert!(selector
            .contains("System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True"));
        assert!(selector.contains("System.DeviceInterface.Hid.UsagePage:=89"));
        assert!(selector.contains("System.DeviceInterface.Hid.UsageId:=1"));
    }

    /// The exact string `LampArray.GetDeviceSelector()` produces on Windows. A
    /// missing `:` before the `=` turns the selector into free text and the
    /// query fails, so this equality is worth pinning rather than sampling.
    #[test]
    fn the_default_selector_matches_the_one_winrt_builds() {
        assert_eq!(
            selector_text(LAMPARRAY_USAGE_PAGE, LAMPARRAY_USAGE_ID),
            concat!(
                r#"System.Devices.InterfaceClassGuid:="{4D1E55B2-F16F-11CF-88CB-001111000030}" AND "#,
                "System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True AND ",
                "System.DeviceInterface.Hid.UsagePage:=89 AND ",
                "System.DeviceInterface.Hid.UsageId:=1"
            )
        );
    }

    #[test]
    fn selector_takes_its_usage_from_the_arguments() {
        let selector = selector_text(0xff00, 2);
        assert!(selector.contains("UsagePage:=65280"));
        assert!(selector.ends_with("UsageId:=2"));
        assert!(!selector.contains("UsagePage:=89"));
    }

    #[test]
    fn instance_path_yields_vendor_product_and_interface_class() {
        let parts = parse_instance_id(HUNTSMAN);
        assert_eq!(parts.vendor_id, Some(0x1532));
        assert_eq!(parts.product_id, Some(0x02a7));
        assert_eq!(parts.mi, Some(0x04));
        assert_eq!(
            parts.interface_guid.as_deref(),
            Some("4d1e55b2-f16f-11cf-88cb-001111000030")
        );
        assert_eq!(
            hardware_id_of(HUNTSMAN).as_deref(),
            Some("VID_1532&PID_02A7&MI_04")
        );
    }

    #[test]
    fn a_path_without_a_vendor_id_does_not_invent_one() {
        let parts = parse_instance_id(r"\\?\HID#SOMETHINGELSE");
        assert_eq!(parts.vendor_id, None);
        assert_eq!(parts.product_id, None);
        assert_eq!(hardware_id_of(r"\\?\HID#SOMETHINGELSE"), None);
        // A root-enumerated device has no VID, but its hardware id is still the
        // prefix the driver chose — which is what virtual-device detection uses.
        assert_eq!(
            hardware_id_of(r"ROOT\ATKChromaLampArray\0000").as_deref(),
            Some(r"ROOT\ATKChromaLampArray")
        );
    }

    #[test]
    fn the_virtual_device_is_recognised_by_hardware_prefix() {
        assert!(is_project_virtual_device(
            r"ROOT\ATKChromaLampArray\0000",
            None,
            None
        ));
        assert!(is_project_virtual_device(
            r"ROOT#ATKChromALampArray#0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
            None,
            None
        ));
        assert!(!is_project_virtual_device(HUNTSMAN, None, None));
        assert!(!is_project_virtual_device("", None, None));
    }

    #[test]
    fn a_pinned_container_guid_also_matches() {
        let guid = "4d1e55b2-f16f-11cf-88cb-001111000030";
        assert!(is_project_virtual_device(
            HUNTSMAN,
            Some("4D1E55B2-F16F-11CF-88CB-001111000030"),
            Some(guid)
        ));
        assert!(!is_project_virtual_device(
            HUNTSMAN,
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
            Some(guid)
        ));
        // An empty pin must not match every device.
        assert!(!is_project_virtual_device(HUNTSMAN, Some(""), Some("")));
    }

    #[test]
    fn guids_render_the_way_windows_prints_them() {
        let guid = windows::core::GUID {
            data1: 0x4d1e55b2,
            data2: 0xf16f,
            data3: 0x11cf,
            data4: [0x88, 0xcb, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30],
        };
        assert_eq!(format_guid(&guid), "4d1e55b2-f16f-11cf-88cb-001111000030");
    }

    #[test]
    fn the_update_interval_round_trips_from_ticks() {
        // 33.333 ms, the value the Huntsman V3 Pro TKL reports.
        assert!((timespan_ms(333_330) - 33.333).abs() < 0.001);
        assert_eq!(timespan_ms(0), 0.0);
        assert_eq!(format_interval(0.0), "not reported");
        assert!(format_interval(33.333).contains("33.333 ms"));
    }

    #[test]
    fn lamp_positions_convert_from_the_winrt_float_to_millimetres() {
        // The Huntsman V3 Pro TKL, as the driver reports it: a 0.36212 unit wide
        // bounding box for a 362 mm wide keyboard.
        assert!((position_mm(0.36212) - 362.12).abs() < 0.01);
        assert!((position_mm(0.019) - 19.0).abs() < 0.001);
        assert_eq!(position_mm(0.0), 0.0);
    }

    #[test]
    fn kinds_and_purposes_read_back_as_names() {
        assert_eq!(kind_label(0), "Undefined");
        assert_eq!(kind_label(1), "Keyboard");
        assert_eq!(kind_label(13), "Speaker");
        assert_eq!(kind_label(99), "Undefined");

        assert_eq!(describe_purposes(0), "Undefined");
        assert_eq!(describe_purposes(1), "Control");
        assert_eq!(describe_purposes(1 | 16), "Control|Illumination");
        assert_eq!(describe_purposes(2 | 4 | 8), "Accent|Branding|Status");
        // A bit this projection does not name is shown as a number, not dropped.
        assert_eq!(describe_purposes(0x8000), "0x8000");
    }

    #[test]
    fn snapshot_diff_reports_what_appeared_and_disappeared() {
        let before = Snapshot {
            ids: ["a", "b"].iter().map(|id| id.to_string()).collect(),
        };
        let after = Snapshot {
            ids: ["b", "c"].iter().map(|id| id.to_string()).collect(),
        };
        let (added, removed) = before.diff(&after);
        assert_eq!(added, vec!["c".to_string()]);
        assert_eq!(removed, vec!["a".to_string()]);
        assert_eq!(before.len(), 2);

        let (same_added, same_removed) = before.diff(&before);
        assert!(same_added.is_empty() && same_removed.is_empty());
        assert!(Snapshot::default().is_empty());
    }

    #[test]
    fn inspect_resolves_an_index_or_a_fragment() {
        let devices = vec![
            summary(HUNTSMAN, 1),
            summary(r"ROOT\ATKChromaLampArray\0000", 1),
        ];
        assert_eq!(
            resolve(&devices, "0").map(|d| d.instance_id.as_str()),
            Ok(HUNTSMAN)
        );
        assert!(resolve(&devices, "1").is_ok());
        assert!(resolve(&devices, "02a7").is_ok());
        assert!(resolve(&devices, "atkchromalamparray").is_ok());
        assert!(resolve(&devices, "9").is_err());
        assert!(resolve(&devices, "nothing-like-this").is_err());
        assert!(resolve(&[], "0").is_err());
    }

    #[test]
    fn an_ambiguous_fragment_lists_the_candidates() {
        let devices = vec![
            summary(r"ROOT\ATKChromaLampArray\0000", 1),
            summary(r"ROOT\ATKChromaLampArray\0001", 1),
        ];
        let error = resolve(&devices, "atkchroma").unwrap_err();
        assert!(error.contains("matches 2 devices"), "{error}");
        assert!(error.contains("[0]") && error.contains("[1]"), "{error}");
    }

    /// Needs the real keyboard. Run with `--ignored` on the machine that has it:
    /// `cargo test -p atkbridge-cli -- --ignored`.
    #[test]
    #[ignore = "needs a real LampArray attached (Razer Huntsman V3 Pro TKL, 86 lamps)"]
    fn the_attached_keyboard_enumerates() {
        let devices = enumerate_devices().expect("LampArray enumeration failed");
        assert!(
            !devices.is_empty(),
            "no LampArray devices; Windows was asked for {}",
            selector_text(LAMPARRAY_USAGE_PAGE, LAMPARRAY_USAGE_ID)
        );
        for device in &devices {
            println!("{device:#?}");
            assert!(
                device.error.is_none(),
                "device {} did not read completely: {:?}",
                device.instance_id,
                device.error
            );
            assert!(device.lamp_count > 0);
        }
        let detail = inspect_device(&devices[0].instance_id).expect("inspect failed");
        assert!(!detail.lamps.is_empty());
        println!("{detail:#?}");
    }

    /// The INF and the installer script are the two places outside Rust that
    /// spell the device identity. If either drifts from these constants, the
    /// driver installs under a name the CLI cannot find - and the symptom is a
    /// misleading "not installed" rather than an obvious mismatch.
    #[test]
    fn the_inf_and_the_installer_agree_with_this_module() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("drivers")
            .join("ATK.VirtualLampArray");

        let inf_bytes = std::fs::read(root.join("driver").join("ATK.VirtualLampArray.inf"))
            .expect("the INF is part of the repository");
        // Support both UTF-16LE (with BOM) and UTF-8 INF encodings.
        let inf: String = if inf_bytes.starts_with(&[0xFF, 0xFE]) {
            inf_bytes[2..]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<u16>>()
                .into_iter()
                .map(|c| char::from_u32(c as u32).unwrap_or('\u{FFFD}'))
                .collect()
        } else {
            String::from_utf8_lossy(&inf_bytes).into_owned()
        };

        assert!(
            inf.contains(PROJECT_VIRTUAL_DISPLAY),
            "the INF must declare {PROJECT_VIRTUAL_DISPLAY}"
        );
        assert!(
            inf.to_ascii_lowercase().contains(PROJECT_VIRTUAL_CONTAINER),
            "the INF's ContainerID must be {PROJECT_VIRTUAL_CONTAINER}"
        );

        let installer = std::fs::read_to_string(root.join("installer").join("AtkVlamp.Common.ps1"))
            .expect("the installer helper is part of the repository");
        assert!(
            installer.contains(PROJECT_VIRTUAL_DISPLAY),
            "the installer must target {PROJECT_VIRTUAL_DISPLAY}"
        );
    }
}
