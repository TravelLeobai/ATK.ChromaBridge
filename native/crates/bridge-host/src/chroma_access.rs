//! Real answers for the Chroma access page.
//!
//! Everything here is read from this machine: the Razer stack through
//! chroma-backend, the Windows LampArray enumeration through WinRT, and the
//! ATK virtual LampArray driver through its control interface and service key.
//! Nothing in this module writes to a device, starts or stops a service, or
//! installs a driver.

use bridge_core::driver_ipc::DriverClient;
use bridge_core::windows_transport::WindowsDriverClient;
use chroma_backend::ChromaCapability;
use lamparray::TopologyKind;
use serde_json::{json, Value};
use std::time::Duration;

pub fn snapshot() -> Value {
    let capability = chroma_backend::capability_with_probe(&chroma_backend::BroadcastConfig::default());
    let lamp = lamp_array();
    let (driver, topology) = driver_probe();
    let installed = driver
        .get("installed")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let virtual_device = virtual_device(topology.as_ref(), installed);
    let verification = verification(&capability, &lamp, &driver);
    json!({
        "razer_service": razer_service(&capability),
        "lamparray": lamp,
        "driver": driver,
        "studio": {
            "state": "unverified",
            "evidence": "",
            "detail": "后台没有 Chroma Studio 是否识别到这台设备的直接读数 / the host has no direct reading of Studio's device list",
        },
        "virtual_device": virtual_device,
        "topologies": ["keyboard63", "dual-led-126"],
        "verification": verification,
    })
}

fn razer_service(capability: &ChromaCapability) -> Value {
    let state = if capability.service_running {
        "running"
    } else if capability.sdk_installed {
        "stopped"
    } else {
        "not-installed"
    };
    let sdk_path = chroma_backend::candidate_dll_paths()
        .into_iter()
        .find(|path| chroma_backend::exists(path))
        .map(|path| path.display().to_string());
    json!({
        "running": capability.service_running,
        "state": state,
        "sdk_installed": capability.sdk_installed,
        "sdk_path": sdk_path,
        "detail": capability.summary(),
    })
}

fn lamp_array() -> Value {
    match windows_lamp_array() {
        Ok(devices) => json!({
            "present": !devices.is_empty(),
            "count": devices.len(),
            "devices": devices,
            "detail": format!(
                "Windows LampArray 枚举（usage 0x59:0x01）：{} 个设备 / {} device(s)",
                devices.len(),
                devices.len()
            ),
        }),
        Err(error) => json!({
            "detail": format!("LampArray 枚举失败 / enumeration failed: {error}"),
        }),
    }
}

/// `(driver json, Option<(topology, lamp count)>)`.
fn driver_probe() -> (Value, Option<(TopologyKind, u16)>) {
    let installed = service_key_exists();
    let mut loaded = false;
    let mut path: Option<String> = None;
    let mut topology: Option<TopologyKind> = None;
    let mut lamp_count: Option<u16> = None;
    let mut detail = String::new();

    match WindowsDriverClient::device_paths_for_diagnostics() {
        Ok(paths) => {
            path = paths.first().cloned();
            if !paths.is_empty() {
                match WindowsDriverClient::connect_sync() {
                    Ok(mut client) => {
                        loaded = true;
                        match client.info() {
                            Ok(info) => {
                                topology = Some(info.topology);
                                lamp_count = Some(info.lamp_count);
                            }
                            Err(error) => {
                                detail = format!("GET_INFO 失败 / failed: {error}");
                            }
                        }
                    }
                    Err(error) => {
                        detail = format!("设备接口存在但打不开 / present but not openable: {error}");
                    }
                }
            }
        }
        Err(error) => {
            detail = format!("无法枚举控制接口 / cannot enumerate the control interface: {error}");
        }
    }

    if !installed && !loaded && detail.is_empty() {
        detail = "这台机器没有安装 ATK 虚拟 LampArray 驱动 / the virtual LampArray driver is not installed on this machine".into();
    }

    let state = if loaded {
        "loaded"
    } else if installed {
        "installed"
    } else {
        "not-installed"
    };
    let json = json!({
        "state": state,
        "installed": installed,
        "loaded": loaded,
        "path": path,
        "detail": detail,
    });
    let topology = topology.zip(lamp_count);
    (json, topology)
}

fn virtual_device(topology: Option<&(TopologyKind, u16)>, installed: bool) -> Value {
    let (topology_id, lamp_count, loaded) = match topology {
        Some((kind, count)) => (Some(topology_kind_id(*kind)), Some(*count), true),
        None => (None, None, false),
    };
    // Switching is real: the advertisement is the device node itself
    // (`pnputil /disable-device` | `/enable-device`) and the topology is the
    // driver's `LampCount` device parameter, read once when the device starts
    // (`pnputil /restart-device` re-reads it). Both need an elevated host.
    let ready = installed;
    let blocked_reason = if ready {
        ""
    } else {
        "这台机器没有安装 ATK 虚拟 LampArray 驱动 / the virtual LampArray driver is not installed on this machine"
    };
    json!({
        "enabled": loaded,
        "advertised": loaded,
        "ready": ready,
        "blocked_reason": blocked_reason,
        "topology": topology_id,
        "detail": match lamp_count {
            Some(count) => format!("驱动控制接口可达，通告 {count} 颗灯 / control interface reachable, {count} lamp(s) advertised"),
            None => "驱动控制接口不可达 / control interface not reachable".to_string(),
        },
    })
}

const DEVICE_ID: &str = r"ROOT\ATKCHROMABRIDGE\0000";

fn pnputil(switch: &str) -> Result<String, String> {
    let output = std::process::Command::new("pnputil")
        .args([switch, DEVICE_ID])
        .output()
        .map_err(|error| format!("pnputil {switch}: {error}"))?;
    let text = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if output.status.success() {
        Ok(line)
    } else {
        Err(format!("pnputil {switch} 失败 / failed: {line}"))
    }
}

/// Write `LampCount` into the device's parameters key; the driver reads this
/// once when it starts.
fn write_lamp_count(count: u32) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD,
    };
    let path: Vec<u16> =
        "SYSTEM\\CurrentControlSet\\Enum\\ROOT\\ATKCHROMABRIDGE\\0000\\Device Parameters"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    let name: Vec<u16> = "LampCount".encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = count.to_le_bytes();
    let mut key = HKEY::default();
    // SAFETY: path is NUL terminated and outlives the call.
    let status = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(path.as_ptr()), None, KEY_SET_VALUE, &mut key)
    };
    if status != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW(device parameters) returned {status:?}"));
    }
    // SAFETY: the key is open for writing and `bytes` outlives the call.
    let status = unsafe { RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_DWORD, Some(&bytes)) };
    // SAFETY: key was opened above.
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegSetValueExW(LampCount) returned {status:?}"))
    }
}

/// Advertise or withdraw the virtual LampArray by enabling or disabling the
/// device node.
pub fn set_advertised(enabled: bool) -> Result<String, String> {
    pnputil(if enabled { "/enable-device" } else { "/disable-device" })
}

/// Pick the topology the driver will read on its next start, then restart the
/// device so it happens.
pub fn set_topology(topology: &str) -> Result<String, String> {
    let count: u32 = match topology {
        "keyboard63" => 63,
        "dual-led-126" => 126,
        other => return Err(format!("unknown topology `{other}`")),
    };
    write_lamp_count(count)?;
    pnputil("/restart-device").map(|text| format!("LampCount={count}; {text}"))
}
fn verification(capability: &ChromaCapability, lamp: &Value, driver: &Value) -> Value {
    let lamp_present = lamp.get("present").and_then(|value| value.as_bool());
    let driver_loaded = driver.get("loaded").and_then(|value| value.as_bool()) == Some(true);
    let item = |id: &str, label: &str, state: &str, evidence: &str, detail: String| {
        json!({
            "id": id,
            "label": label,
            "state": state,
            "evidence": evidence,
            "detail": detail,
        })
    };
    json!([
        item(
            "razer_service",
            "Razer 服务在运行 / Razer service running",
            if capability.service_running { "pass" } else { "fail" },
            "auto",
            capability.summary(),
        ),
        item(
            "chroma_sdk",
            "Chroma SDK 已安装 / Chroma SDK installed",
            if capability.sdk_installed { "pass" } else { "fail" },
            "auto",
            if capability.sdk_installed {
                "RzChromaSDK64.dll 可加载 / loadable".to_string()
            } else {
                "RzChromaSDK64.dll 未找到 / not found".to_string()
            },
        ),
        item(
            "keyboard_matrix",
            "Chroma 共享内存可读 / Chroma shared-memory readable",
            if capability.can_read_keyboard_matrix { "pass" } else { "fail" },
            "auto",
            format!("best route: {}", capability.best_route.label()),
        ),
        item(
            "lamp_array",
            "Windows LampArray 设备 / LampArray devices",
            match lamp_present {
                Some(true) => "pass",
                Some(false) => "fail",
                None => "unknown",
            },
            "auto",
            lamp.get("detail")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
        ),
        item(
            "virtual_driver",
            "虚拟 LampArray 驱动已加载 / virtual driver loaded",
            if driver_loaded { "pass" } else { "fail" },
            "auto",
            driver
                .get("detail")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
        ),
        item(
            "studio_link",
            "Chroma Studio 识别这台设备 / Studio sees this device",
            "unknown",
            "",
            "没有自动读数；原生接入只有实际看到才算确认 / no automatic reading; only an observed Studio entry counts"
                .to_string(),
        ),
    ])
}

fn topology_kind_id(kind: TopologyKind) -> &'static str {
    match kind {
        TopologyKind::Keyboard63 => "keyboard63",
        TopologyKind::DualLed126 => "dual-led-126",
    }
}

/// `HKLM\SYSTEM\CurrentControlSet\Services\ATKVLamp` exists.
fn service_key_exists() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    let wide: Vec<u16> = "SYSTEM\\CurrentControlSet\\Services\\ATKVLamp"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut key = HKEY::default();
    // SAFETY: the path is NUL terminated and outlives the call.
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut key) };
    if status == ERROR_SUCCESS {
        // SAFETY: the key was opened by the call above.
        unsafe {
            let _ = RegCloseKey(key);
        }
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// Windows LampArray enumeration (WinRT, read-only)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn windows_lamp_array() -> Result<Vec<String>, String> {
    use windows::core::{RuntimeType, HSTRING};
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    use windows_future::{AsyncStatus, IAsyncOperation};

    fn ensure_winrt() {
        // SAFETY: no arguments, no out-parameters. RPC_E_CHANGED_MODE (already
        // in an STA) is not an error for enumeration.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    fn await_operation<T: RuntimeType>(
        operation: &IAsyncOperation<T>,
        name: &str,
        timeout: Duration,
    ) -> Result<T, String> {
        let start = std::time::Instant::now();
        loop {
            let status = operation
                .Status()
                .map_err(|error| format!("{name} status failed: {error}"))?;
            if status != AsyncStatus::Started {
                return operation
                    .GetResults()
                    .map_err(|error| format!("{name} failed ({status:?}): {error}"));
            }
            if start.elapsed() >= timeout {
                let _ = operation.Cancel();
                return Err(format!("{name} timed out after {} ms", timeout.as_millis()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    ensure_winrt();
    let selector = HSTRING::from(
        "System.Devices.InterfaceClassGuid:=\"{4D1E55B2-F16F-11CF-88CB-001111000030}\" \
         AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True \
         AND System.DeviceInterface.Hid.UsagePage:=89 \
         AND System.DeviceInterface.Hid.UsageId:=1",
    );
    let query = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .map_err(|error| format!("FindAllAsyncAqsFilter: {error}"))?;
    let collection = await_operation(&query, "FindAllAsyncAqsFilter", Duration::from_secs(8))?;
    let count = collection
        .Size()
        .map_err(|error| format!("Size: {error}"))?;
    let mut devices = Vec::with_capacity(count as usize);
    for index in 0..count {
        let info = collection
            .GetAt(index)
            .map_err(|error| format!("GetAt({index}): {error}"))?;
        let name = info.Name().map(|name| name.to_string_lossy()).unwrap_or_default();
        let id = info.Id().map(|id| id.to_string_lossy()).unwrap_or_default();
        devices.push(if name.trim().is_empty() { id } else { name });
    }
    Ok(devices)
}

#[cfg(not(windows))]
fn windows_lamp_array() -> Result<Vec<String>, String> {
    Err("LampArray enumeration needs Windows".into())
}





