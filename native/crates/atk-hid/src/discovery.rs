//! Device discovery: which HID collections belong to a supported keyboard.
//!
//! The rule is deliberately conservative. A collection is claimed only when its
//! usage page and usage match, its vendor id matches, and either its product id
//! is catalogued or its product string matches a hint from the device model. A
//! keyboard from another vendor that happens to expose the same VIA collection
//! is never claimed.

use crate::win::HidCandidate;
use device_models::{DeviceModel, Transport};

/// A candidate that survived the filter, with the reason it did.
#[derive(Debug, Clone)]
pub struct Discovered {
    pub model_id: String,
    pub model_name: String,
    pub candidate: HidCandidate,
    /// True when the product id was not catalogued and the match relied on hints.
    /// The UI must show this, because it means the model may be wrong.
    pub matched_by_hint: bool,
    /// True when this is a simulated device.
    pub simulated: bool,
}

impl Discovered {
    pub fn describe(&self) -> String {
        format!(
            "{} [{}] {:04x}:{:04x} {} usage {:04x}:{:04x}{}",
            self.model_name,
            self.model_id,
            self.candidate.vendor_id,
            self.candidate.product_id,
            self.candidate.product.as_deref().unwrap_or("?"),
            self.candidate.usage_page,
            self.candidate.usage,
            if self.matched_by_hint {
                " (matched by product string)"
            } else {
                ""
            }
        )
    }
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Does this candidate match the model's USB filter?
pub fn candidate_matches(model: &DeviceModel, candidate: &HidCandidate) -> Option<bool> {
    let (vendor_id, product_ids, usage_page, usage, product_hints, manufacturer_hints) =
        match &model.transport {
            Transport::AtkViaRawHid {
                vendor_id,
                product_ids,
                usage_page,
                usage,
                product_string_hints,
                manufacturer_string_hints,
                ..
            } => (
                *vendor_id,
                product_ids,
                *usage_page,
                *usage,
                product_string_hints,
                manufacturer_string_hints,
            ),
            Transport::Mock { .. } => return None,
        };

    if candidate.vendor_id != vendor_id {
        return None;
    }
    if candidate.usage_page != usage_page || candidate.usage != usage {
        return None;
    }

    if product_ids.contains(&candidate.product_id) {
        return Some(false);
    }

    let product = candidate.product.clone().unwrap_or_default();
    let manufacturer = candidate.manufacturer.clone().unwrap_or_default();
    let by_product = product_hints
        .iter()
        .any(|hint| contains_ignore_case(&product, hint));
    let by_manufacturer = manufacturer_hints
        .iter()
        .any(|hint| contains_ignore_case(&manufacturer, hint));

    if by_product || by_manufacturer {
        return Some(true);
    }

    // A catalogued product id that is not ours: refuse. An uncatalogued one with
    // no string evidence: refuse. Guessing here means writing to a stranger's
    // keyboard.
    None
}

/// Enumerate and filter. Errors are reported per-call, not per-device: one
/// inaccessible collection must not hide the rest.
pub fn discover(models: &[DeviceModel]) -> (Vec<Discovered>, Option<String>) {
    #[cfg(windows)]
    {
        match crate::win::enumerate() {
            Ok(candidates) => {
                let mut found = Vec::new();
                for candidate in candidates {
                    for model in models {
                        if let Some(matched_by_hint) = candidate_matches(model, &candidate) {
                            found.push(Discovered {
                                model_id: model.id.clone(),
                                model_name: model.display_name.clone(),
                                candidate: candidate.clone(),
                                matched_by_hint,
                                simulated: false,
                            });
                            break;
                        }
                    }
                }
                (found, None)
            }
            Err(error) => (Vec::new(), Some(error.to_string())),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = models;
        (
            Vec::new(),
            Some("HID enumeration is only implemented on Windows".into()),
        )
    }
}

/// The simulated device, presented through the same struct so the UI has one list.
pub fn simulated(model: &DeviceModel) -> Option<Discovered> {
    if !model.transport.is_mock() {
        return None;
    }
    Some(Discovered {
        model_id: model.id.clone(),
        model_name: model.display_name.clone(),
        candidate: HidCandidate {
            path: format!("mock://{}", model.id),
            vendor_id: 0,
            product_id: 0,
            version_number: 0,
            usage_page: 0xff60,
            usage: 0x61,
            product: Some(model.display_name.clone()),
            manufacturer: Some("ATK ChromaBridge simulator".into()),
            serial: Some("SIMULATED".into()),
            input_report_len: 32,
            output_report_len: 32,
            feature_report_len: 0,
        },
        matched_by_hint: false,
        simulated: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use device_models::BUILTIN_FUZZY63_V2;

    fn model() -> DeviceModel {
        DeviceModel::from_json(BUILTIN_FUZZY63_V2).unwrap()
    }

    fn candidate(
        vendor: u16,
        product: u16,
        usage_page: u16,
        usage: u16,
        name: &str,
    ) -> HidCandidate {
        HidCandidate {
            path: "\\\\?\\hid#test".into(),
            vendor_id: vendor,
            product_id: product,
            version_number: 0x0100,
            usage_page,
            usage,
            product: Some(name.into()),
            manufacturer: None,
            serial: None,
            input_report_len: 32,
            output_report_len: 32,
            feature_report_len: 0,
        }
    }

    #[test]
    fn fuzzy_product_string_is_accepted_but_flagged() {
        let result = candidate_matches(
            &model(),
            &candidate(0x373b, 0x9999, 0xff60, 0x61, "VELOTA FUZZY63 V2"),
        );
        assert_eq!(result, Some(true));
    }

    #[test]
    fn unknown_product_on_the_right_vendor_is_refused() {
        let result = candidate_matches(
            &model(),
            &candidate(0x373b, 0x9999, 0xff60, 0x61, "ATK RS7"),
        );
        assert_eq!(result, None, "a stranger's keyboard must not be claimed");
    }

    #[test]
    fn the_keyboard_collection_is_not_the_config_collection() {
        let result = candidate_matches(
            &model(),
            &candidate(0x373b, 0x12a6, 0x0001, 0x0006, "VELOTA FUZZY63"),
        );
        assert_eq!(result, None);
    }

    #[test]
    fn a_catalogued_product_id_wins_without_strings() {
        let mut model = model();
        if let Transport::AtkViaRawHid { product_ids, .. } = &mut model.transport {
            product_ids.push(0x12a6);
        }
        let result = candidate_matches(&model, &candidate(0x373b, 0x12a6, 0xff60, 0x61, ""));
        assert_eq!(result, Some(false));
    }

    #[test]
    fn other_vendor_is_refused() {
        assert_eq!(
            candidate_matches(
                &model(),
                &candidate(0x1a81, 0x207e, 0xff60, 0x61, "FUZZY63")
            ),
            None
        );
    }
}
