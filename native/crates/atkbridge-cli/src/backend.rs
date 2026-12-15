//! Backend selection and output provenance.
//!
//! The rule this module exists to enforce: a command that targets the real
//! keyboard never *silently* lands on the simulator. The old `cmd_light`
//! fallback ("No hardware found; writing to the simulator instead.") polluted
//! real-device acceptance, because "simulator accepted LED ..." looks like a
//! result unless you read every line.
//!
//! Selection policy:
//!
//! * `--simulator` — the simulator, explicitly and only then.
//! * `--require-real` — real device or a clear error with a non-zero exit;
//!   never the simulator, for reads and writes alike.
//! * write commands without `--simulator` — real device or error; the silent
//!   fallback is gone by default, not just under `--require-real`.
//! * read commands that historically offered the simulator (`inspect`) may
//!   still fall back, but only when neither flag forbids it, and the output is
//!   labelled as simulated.
//!
//! Every machine-readable JSON result carries the same provenance block
//! ([`provenance_json`]): `backend`, `simulated`, `device_present`, `vid`,
//! `pid`, `firmware`. A simulator result can never be mistaken for a hardware
//! measurement by a consumer that reads those fields.

use atk_hid::discovery::Discovered;
use atk_hid::error::TransportError;
use atk_hid::{AtkSession, SessionInfo};
use device_models::DeviceModel;

/// Which backend a command will talk to, decided before any handle is opened.
#[derive(Debug, Clone)]
pub enum BackendChoice {
    Real(Discovered),
    Simulator(DeviceModel),
}

impl BackendChoice {
    pub fn is_simulated(&self) -> bool {
        matches!(self, BackendChoice::Simulator(_))
    }
}

/// Decide the backend. Pure: no enumeration, no I/O, so every branch is
/// unit-testable without a keyboard.
///
/// * `require_real` — `--require-real`.
/// * `simulator` — `--simulator` (or the legacy `--mock` alias).
/// * `allow_simulator_fallback` — true only for read commands that historically
///   offered the simulator when no hardware was found. Write commands pass
///   false: no silent fallback, ever.
pub fn select_backend(
    require_real: bool,
    simulator: bool,
    allow_simulator_fallback: bool,
    found: &[Discovered],
    models: &[DeviceModel],
) -> Result<BackendChoice, String> {
    if require_real && simulator {
        return Err(
            "--require-real and --simulator are mutually exclusive; nothing was sent".into(),
        );
    }
    if simulator {
        let model = models
            .iter()
            .find(|model| model.is_mock())
            .ok_or("no simulated device definition is available")?;
        return Ok(BackendChoice::Simulator(model.clone()));
    }
    if let Some(entry) = found.first() {
        return Ok(BackendChoice::Real(entry.clone()));
    }
    if require_real {
        return Err(
            "require-real: no matching HID collection was found (device absent, or its \
             configuration collection is held open by another process such as ATK HUB). \
             Refusing to fall back to the simulator. Nothing was sent."
                .into(),
        );
    }
    if !allow_simulator_fallback {
        return Err(
            "no matching HID collection was found; this command never falls back to the \
             simulator silently. Pass --simulator to target the simulator explicitly, or \
             connect the device. Nothing was sent."
                .into(),
        );
    }
    let model = models
        .iter()
        .find(|model| model.is_mock())
        .ok_or("no simulated device definition is available")?;
    Ok(BackendChoice::Simulator(model.clone()))
}

/// Open the chosen backend. A real-open failure propagates as an error; this
/// function has no path from a failed real open to the simulator, which is the
/// structural guarantee behind "open failure never falls back".
pub fn open_backend<R, M>(
    choice: BackendChoice,
    open_real: R,
    open_mock: M,
) -> Result<AtkSession, Box<dyn std::error::Error>>
where
    R: FnOnce(&Discovered) -> Result<AtkSession, TransportError>,
    M: FnOnce(&DeviceModel) -> AtkSession,
{
    match choice {
        BackendChoice::Real(entry) => Ok(open_real(&entry)?),
        BackendChoice::Simulator(model) => Ok(open_mock(&model)),
    }
}

/// The provenance block every machine-readable JSON result must carry.
///
/// `device_present` is about the *real* device: it stays true when hardware is
/// plugged in even if the caller explicitly chose `--simulator`, so a consumer
/// can tell "no hardware" apart from "hardware ignored on purpose".
pub fn provenance_json(info: &SessionInfo, device_present: bool) -> serde_json::Value {
    serde_json::json!({
        "backend": if info.simulated { "simulator" } else { "real" },
        "simulated": info.simulated,
        "device_present": device_present,
        "vid": info.vendor_id,
        "pid": info.product_id,
        "vid_hex": format!("{:04x}", info.vendor_id),
        "pid_hex": format!("{:04x}", info.product_id),
        "firmware": info.firmware,
    })
}

/// Merge the provenance block into an existing JSON object.
pub fn merge_provenance(
    mut value: serde_json::Value,
    info: &SessionInfo,
    device_present: bool,
) -> serde_json::Value {
    if let (Some(target), Some(source)) = (
        value.as_object_mut(),
        provenance_json(info, device_present).as_object(),
    ) {
        for (key, item) in source {
            target.insert(key.clone(), item.clone());
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use atk_hid::win::HidCandidate;
    use atk_hid::SessionInfo;
    use atk_protocol::SafetyPolicy;
    use std::cell::Cell;

    fn models() -> Vec<DeviceModel> {
        device_models::builtin_models().expect("built-in models parse")
    }

    fn real_entry() -> Discovered {
        Discovered {
            model_id: "velota-fuzzy63-v2".into(),
            model_name: "ATK VELOTA FUZZY63 V2".into(),
            candidate: HidCandidate {
                path: "\\\\?\\hid#vid_373b&pid_12a6&mi_01#test".into(),
                vendor_id: 0x373b,
                product_id: 0x12a6,
                version_number: 0x0220,
                usage_page: 0xff60,
                usage: 0x0061,
                product: Some("FUZZY63 V2".into()),
                manufacturer: Some("Velota".into()),
                serial: None,
                input_report_len: 385,
                output_report_len: 385,
                feature_report_len: 0,
            },
            matched_by_hint: false,
            simulated: false,
        }
    }

    #[test]
    fn require_real_without_a_device_fails_instead_of_simulating() {
        let error = select_backend(true, false, true, &[], &models()).unwrap_err();
        assert!(error.contains("require-real"), "{error}");
        assert!(error.contains("Refusing to fall back"), "{error}");
    }

    #[test]
    fn a_write_without_a_device_fails_by_default() {
        // No --require-real passed: writes still must not silently simulate.
        let error = select_backend(false, false, false, &[], &models()).unwrap_err();
        assert!(error.contains("never falls back"), "{error}");
        assert!(error.contains("--simulator"), "{error}");
    }

    #[test]
    fn inspect_may_still_offer_the_simulator_when_nothing_forbids_it() {
        let choice = select_backend(false, false, true, &[], &models()).unwrap();
        assert!(choice.is_simulated());
    }

    #[test]
    fn require_real_overrides_the_legacy_inspect_fallback() {
        assert!(select_backend(true, false, true, &[], &models()).is_err());
    }

    #[test]
    fn explicit_simulator_wins_even_when_hardware_is_present() {
        let found = vec![real_entry()];
        let choice = select_backend(false, true, false, &found, &models()).unwrap();
        assert!(choice.is_simulated());
    }

    #[test]
    fn require_real_and_simulator_together_are_a_usage_error() {
        let error = select_backend(true, true, false, &[], &models()).unwrap_err();
        assert!(error.contains("mutually exclusive"), "{error}");
    }

    #[test]
    fn require_real_with_a_device_selects_the_real_backend() {
        let found = vec![real_entry()];
        let choice = select_backend(true, false, false, &found, &models()).unwrap();
        assert!(!choice.is_simulated());
    }

    #[test]
    fn a_failed_real_open_never_opens_the_simulator() {
        let found = vec![real_entry()];
        let choice = select_backend(true, false, false, &found, &models()).unwrap();
        let mock_opens = Cell::new(0usize);
        let result = open_backend(
            choice,
            |_entry| Err(TransportError::Os("CreateFileW: access denied".into())),
            |_model| {
                mock_opens.set(mock_opens.get() + 1);
                unreachable!("the simulator must not be opened after a real-open failure")
            },
        );
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("a failed real open must propagate as an error"),
        };
        assert!(error.to_string().contains("CreateFileW"), "{error}");
        assert_eq!(mock_opens.get(), 0, "no fallback happened");
    }

    #[test]
    fn explicit_simulator_mode_opens_and_writes_normally() {
        let choice = select_backend(false, true, false, &[], &models()).unwrap();
        let mut session = open_backend(
            choice,
            |_entry| unreachable!("real opener must not run in --simulator mode"),
            |model| {
                let transport = atk_hid::mock::MockTransport::new(atk_hid::mock::MockConfig {
                    led_count: model.lighting.led_count as usize,
                    ..Default::default()
                });
                let info = SessionInfo {
                    product: Some(model.display_name.clone()),
                    simulated: true,
                    ..Default::default()
                };
                AtkSession::new(Box::new(transport), SafetyPolicy::default(), info)
            },
        )
        .unwrap();
        session.identify().unwrap();
        assert!(session.info().simulated);
        session
            .write_led(0, atk_protocol::Rgb::new(0, 0, 0x40))
            .unwrap();
        let readback = session.read_key_light(0).unwrap();
        assert_eq!(readback, atk_protocol::Rgb::new(0, 0, 0x40));
    }

    #[test]
    fn provenance_marks_simulator_and_real_apart() {
        let real = SessionInfo {
            vendor_id: 0x373b,
            product_id: 0x12a6,
            firmware: Some("2.20".into()),
            simulated: false,
            ..Default::default()
        };
        let value = provenance_json(&real, true);
        assert_eq!(value["backend"], "real");
        assert_eq!(value["simulated"], false);
        assert_eq!(value["device_present"], true);
        assert_eq!(value["vid"], 0x373b);
        assert_eq!(value["pid"], 0x12a6);
        assert_eq!(value["firmware"], "2.20");

        let simulated = SessionInfo {
            simulated: true,
            ..Default::default()
        };
        let value = provenance_json(&simulated, false);
        assert_eq!(value["backend"], "simulator");
        assert_eq!(value["simulated"], true);
        assert_eq!(value["device_present"], false);
        assert!(value["firmware"].is_null());
    }

    #[test]
    fn device_present_stays_true_when_hardware_is_ignored_on_purpose() {
        // --simulator with the board plugged in: the result is simulated, but
        // the consumer can still see that real hardware was present.
        let simulated = SessionInfo {
            simulated: true,
            ..Default::default()
        };
        let value = provenance_json(&simulated, true);
        assert_eq!(value["backend"], "simulator");
        assert_eq!(value["device_present"], true);
    }
}