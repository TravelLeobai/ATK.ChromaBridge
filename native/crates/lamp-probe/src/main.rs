//! Standalone probe for the Windows LampArray WinRT path.
//!
//! Deliberately has no dependency on bridge-core or atkbridge-cli: the point is
//! to find out whether `LampArray.FromIdAsync` fails because of the device or
//! because of the existing CLI's handling of it. Prints the time each call took
//! and the raw HRESULT, so a hang and a fast failure are distinguishable.

#[cfg(windows)]
fn main() {
    use std::time::Instant;
    use windows::core::HSTRING;
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Lights::LampArray;

    let selector: HSTRING = match LampArray::GetDeviceSelector() {
        Ok(s) => s,
        Err(e) => {
            println!("GetDeviceSelector failed: {e}");
            return;
        }
    };
    println!("selector={}", selector.to_string_lossy());

    let collection = match DeviceInformation::FindAllAsyncAqsFilter(&selector) {
        Ok(op) => match op.join() {
            Ok(c) => c,
            Err(e) => {
                println!("FindAllAsync did not complete: {e}");
                return;
            }
        },
        Err(e) => {
            println!("FindAllAsync failed: {e}");
            return;
        }
    };

    let count = collection.Size().unwrap_or(0);
    println!("count={count}");

    for index in 0..count {
        let info = match collection.GetAt(index) {
            Ok(i) => i,
            Err(e) => {
                println!("GetAt({index}) failed: {e}");
                continue;
            }
        };
        let id: HSTRING = info.Id().unwrap_or_default();
        println!("id={}", id.to_string_lossy());

        let started = Instant::now();
        match LampArray::FromIdAsync(&id) {
            Ok(op) => match op.join() {
                Ok(lamp) => {
                    let kind = lamp.LampArrayKind().map(|k| k.0).unwrap_or(-1);
                    let lamps = lamp.LampCount().unwrap_or(-1);
                    println!(
                        "from_id_ok elapsed_ms={} lamp_count={lamps} kind={kind}",
                        started.elapsed().as_millis()
                    );
                }
                Err(e) => println!(
                    "from_id_failed elapsed_ms={} error={e}",
                    started.elapsed().as_millis()
                ),
            },
            Err(e) => println!(
                "from_id_call_failed elapsed_ms={} error={e}",
                started.elapsed().as_millis()
            ),
        }
    }
}

#[cfg(not(windows))]
fn main() {
    println!("lamp-probe only runs on Windows");
}
