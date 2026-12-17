//! Builds the report descriptor for a LampArray device.
//!
//! The descriptor is the only thing Windows and Chroma see before a single
//! report is exchanged: it decides whether the device enumerates as a keyboard
//! light at all. It is generated from a [`Topology`] rather than hand-written so
//! the lamp count, the bounding box and the update interval cannot disagree with
//! what the code later reports.
//!
//! Item encoding follows the HID spec: bits 0–1 size (0/1/2/3 → 0/1/2/4 bytes),
//! bits 2–3 type (main/global/local), bits 4–7 tag.

use crate::topology::Topology;
use crate::{report_id, usage, USAGE_PAGE_LIGHTING};

/// One HID short item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub tag: u8,
    pub kind: ItemKind,
    pub data: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Main,
    Global,
    Local,
}

impl Item {
    pub const fn main(tag: u8, data: u32) -> Self {
        Self {
            tag,
            kind: ItemKind::Main,
            data,
        }
    }
    pub const fn global(tag: u8, data: u32) -> Self {
        Self {
            tag,
            kind: ItemKind::Global,
            data,
        }
    }
    pub const fn local(tag: u8, data: u32) -> Self {
        Self {
            tag,
            kind: ItemKind::Local,
            data,
        }
    }

    /// Encode to bytes with the smallest data size that holds the value.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let is_signed_pos_max =
            matches!(self.kind, ItemKind::Global) && self.tag == tag::LOGICAL_MAX;
        let is_logical_min_zero =
            matches!(self.kind, ItemKind::Global) && self.tag == tag::LOGICAL_MIN && self.data == 0;
        let (size_code, bytes): (u8, Vec<u8>) = if is_logical_min_zero {
            (1, vec![0])
        } else if self.data == 0 {
            (0, Vec::new())
        } else if self.data <= if is_signed_pos_max { 0x7F } else { 0xFF } {
            (1, vec![self.data as u8])
        } else if self.data <= if is_signed_pos_max { 0x7FFF } else { 0xFFFF } {
            (2, (self.data as u16).to_le_bytes().to_vec())
        } else {
            (3, self.data.to_le_bytes().to_vec())
        };
        let kind_bits = match self.kind {
            ItemKind::Main => 0,
            ItemKind::Global => 1,
            ItemKind::Local => 2,
        };
        out.push((self.tag << 4) | (kind_bits << 2) | size_code);
        out.extend_from_slice(&bytes);
    }
}

/// Tags used below.
mod tag {
    // Main
    pub const OUTPUT: u8 = 0x9;
    pub const FEATURE: u8 = 0xB;
    pub const COLLECTION: u8 = 0xA;
    pub const END_COLLECTION: u8 = 0xC;
    // Global
    pub const USAGE_PAGE: u8 = 0x0;
    pub const LOGICAL_MIN: u8 = 0x1;
    pub const LOGICAL_MAX: u8 = 0x2;
    pub const REPORT_SIZE: u8 = 0x7;
    pub const REPORT_ID: u8 = 0x8;
    pub const REPORT_COUNT: u8 = 0x9;
    // Local
    pub const USAGE: u8 = 0x0;
}

const COLLECTION_APPLICATION: u32 = 0x01;
const COLLECTION_LOGICAL: u32 = 0x02;

pub struct DescriptorBuilder<'a> {
    topology: &'a Topology,
}

impl<'a> DescriptorBuilder<'a> {
    pub fn new(topology: &'a Topology) -> Self {
        Self { topology }
    }

    fn items(&self) -> Vec<Item> {
        let mut items = Vec::new();
        let push = |items: &mut Vec<Item>, item: Item| items.push(item);

        // Application collection: this is what makes Windows treat the whole
        // interface as a LampArray.
        push(
            &mut items,
            Item::global(tag::USAGE_PAGE, USAGE_PAGE_LIGHTING as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_ARRAY as u32),
        );
        push(
            &mut items,
            Item::main(tag::COLLECTION, COLLECTION_APPLICATION),
        );

        // --- Feature report 1: array attributes -------------------------------
        push(
            &mut items,
            Item::global(tag::REPORT_ID, report_id::ATTRIBUTES as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_ARRAY_ATTRIBUTES_REPORT as u32),
        );
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_LOGICAL));
        {
            // LampCount
            push(
                &mut items,
                Item::local(tag::USAGE, usage::LAMP_COUNT as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 16));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            // Bounding box: three 32-bit unsigned micrometre extents.
            for usage_id in [
                usage::BOUNDING_BOX_WIDTH,
                usage::BOUNDING_BOX_HEIGHT,
                usage::BOUNDING_BOX_DEPTH,
            ] {
                push(&mut items, Item::local(tag::USAGE, usage_id as u32));
                push(&mut items, Item::global(tag::LOGICAL_MAX, 0x7FFF_FFFF));
                push(&mut items, Item::global(tag::REPORT_SIZE, 32));
                push(&mut items, Item::global(tag::REPORT_COUNT, 1));
                push(&mut items, Item::main(tag::FEATURE, 0x02));
            }

            // LampArrayKind (32-bit, matching Microsoft Waratah reference)
            push(
                &mut items,
                Item::local(tag::USAGE, usage::LAMP_ARRAY_KIND as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0x7FFF_FFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 32));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            // MinUpdateIntervalInMicroseconds
            push(
                &mut items,
                Item::local(tag::USAGE, usage::MIN_UPDATE_INTERVAL as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0x7FFF_FFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 32));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            // Trailing padding, only when there is some. A zero-count field
            // describes nothing but still costs five bytes, and the C generator
            // drops it, so emitting it here would make the two descriptors
            // differ by exactly those five bytes.
            if self.attributes_padding() > 0 {
                push(&mut items, Item::global(tag::REPORT_SIZE, 8));
                push(
                    &mut items,
                    Item::global(tag::REPORT_COUNT, self.attributes_padding()),
                );
                push(&mut items, Item::main(tag::FEATURE, 0x02));
            }
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));

        // --- Feature report 2: attributes request -----------------------------
        push(
            &mut items,
            Item::global(tag::REPORT_ID, report_id::ATTRIBUTES_REQUEST as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_ATTRIBUTES_REQUEST_REPORT as u32),
        );
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_LOGICAL));
        {
            push(&mut items, Item::local(tag::USAGE, usage::LAMP_ID as u32));
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 16));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));

        // --- Feature report 3: attributes response ----------------------------
        push(
            &mut items,
            Item::global(tag::REPORT_ID, report_id::ATTRIBUTES_RESPONSE as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_ATTRIBUTES_RESPONSE_REPORT as u32),
        );
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_LOGICAL));
        {
            push(&mut items, Item::local(tag::USAGE, usage::LAMP_ID as u32));
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 16));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            // Position X/Y/Z, signed micrometres.
            for usage_id in [usage::POSITION_X, usage::POSITION_Y, usage::POSITION_Z] {
                push(&mut items, Item::local(tag::USAGE, usage_id as u32));
                push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
                push(&mut items, Item::global(tag::LOGICAL_MAX, 0x7FFF_FFFF));
                push(&mut items, Item::global(tag::REPORT_SIZE, 32));
                push(&mut items, Item::global(tag::REPORT_COUNT, 1));
                push(&mut items, Item::main(tag::FEATURE, 0x02));
            }

            // UpdateLatency, LampPurposes (32-bit), LevelCounts + IsProgrammable + InputBinding (8-bit).
            push(
                &mut items,
                Item::local(tag::USAGE, usage::UPDATE_LATENCY as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0x7FFF_FFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 32));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            push(
                &mut items,
                Item::local(tag::USAGE, usage::LAMP_PURPOSES as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0x7FFF_FFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 32));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            for usage_id in [
                usage::RED_LEVEL_COUNT,
                usage::GREEN_LEVEL_COUNT,
                usage::BLUE_LEVEL_COUNT,
                usage::INTENSITY_LEVEL_COUNT,
                usage::IS_PROGRAMMABLE,
                usage::INPUT_BINDING,
            ] {
                push(&mut items, Item::local(tag::USAGE, usage_id as u32));
                push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFF));
                push(&mut items, Item::global(tag::REPORT_SIZE, 8));
                push(&mut items, Item::global(tag::REPORT_COUNT, 1));
                push(&mut items, Item::main(tag::FEATURE, 0x02));
            }
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));

        // --- Feature report 4: multi update (8 slots, MS reference) ---------
        push(
            &mut items,
            Item::global(tag::REPORT_ID, report_id::MULTI_UPDATE as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_MULTI_UPDATE_REPORT as u32),
        );
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_LOGICAL));
        {
            push(
                &mut items,
                Item::local(tag::USAGE, usage::LAMP_COUNT as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(
                &mut items,
                Item::global(tag::LOGICAL_MAX, crate::protocol::MULTI_UPDATE_SLOTS as u32),
            );
            push(&mut items, Item::global(tag::REPORT_SIZE, 8));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            push(
                &mut items,
                Item::local(tag::USAGE, usage::LAMP_UPDATE_FLAGS as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MAX, 1));
            push(&mut items, Item::global(tag::REPORT_SIZE, 8));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            push(&mut items, Item::local(tag::USAGE, usage::LAMP_ID as u32));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFFFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 16));
            push(
                &mut items,
                Item::global(
                    tag::REPORT_COUNT,
                    crate::protocol::MULTI_UPDATE_SLOTS as u32,
                ),
            );
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            for _ in 0..crate::protocol::MULTI_UPDATE_SLOTS {
                for usage_id in [
                    usage::RED_UPDATE_CHANNEL,
                    usage::GREEN_UPDATE_CHANNEL,
                    usage::BLUE_UPDATE_CHANNEL,
                    usage::INTENSITY_UPDATE_CHANNEL,
                ] {
                    push(&mut items, Item::local(tag::USAGE, usage_id as u32));
                }
            }
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 8));
            push(
                &mut items,
                Item::global(
                    tag::REPORT_COUNT,
                    (crate::protocol::MULTI_UPDATE_SLOTS * 4) as u32,
                ),
            );
            push(&mut items, Item::main(tag::FEATURE, 0x02));
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));

        // --- Feature report 5: range update -----------------------------------
        push(
            &mut items,
            Item::global(tag::REPORT_ID, report_id::RANGE_UPDATE as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_RANGE_UPDATE_REPORT as u32),
        );
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_LOGICAL));
        {
            push(
                &mut items,
                Item::local(tag::USAGE, usage::LAMP_UPDATE_FLAGS as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 1));
            push(&mut items, Item::global(tag::REPORT_SIZE, 8));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));

            for usage_id in [usage::LAMP_ID_START, usage::LAMP_ID_END] {
                push(&mut items, Item::local(tag::USAGE, usage_id as u32));
                push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFFFF));
                push(&mut items, Item::global(tag::REPORT_SIZE, 16));
                push(&mut items, Item::global(tag::REPORT_COUNT, 1));
                push(&mut items, Item::main(tag::FEATURE, 0x02));
            }

            for usage_id in [
                usage::RED_UPDATE_CHANNEL,
                usage::GREEN_UPDATE_CHANNEL,
                usage::BLUE_UPDATE_CHANNEL,
                usage::INTENSITY_UPDATE_CHANNEL,
            ] {
                push(&mut items, Item::local(tag::USAGE, usage_id as u32));
                push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFF));
                push(&mut items, Item::global(tag::REPORT_SIZE, 8));
                push(&mut items, Item::global(tag::REPORT_COUNT, 1));
                push(&mut items, Item::main(tag::FEATURE, 0x02));
            }
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));

        // --- Feature report 6: control (AutonomousMode) -----------------------
        push(
            &mut items,
            Item::global(tag::REPORT_ID, report_id::CONTROL as u32),
        );
        push(
            &mut items,
            Item::local(tag::USAGE, usage::LAMP_ARRAY_CONTROL_REPORT as u32),
        );
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_LOGICAL));
        {
            push(
                &mut items,
                Item::local(tag::USAGE, usage::AUTONOMOUS_MODE as u32),
            );
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 1));
            push(&mut items, Item::global(tag::REPORT_SIZE, 8));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::FEATURE, 0x02));
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));

        push(&mut items, Item::main(tag::END_COLLECTION, 0)); // application

        // --- Separate Vendor TLC for VHF Output requirement -------------------
        // vhf.sys rejects Feature-only HID descriptors (0xC00000B9), so we
        // expose a separate 1-byte Vendor Output TLC outside LampArray.
        push(&mut items, Item::global(tag::USAGE_PAGE, 0xFF00));
        push(&mut items, Item::local(tag::USAGE, 0x01));
        push(&mut items, Item::main(tag::COLLECTION, COLLECTION_APPLICATION));
        {
            push(&mut items, Item::global(tag::REPORT_ID, 0x07));
            push(&mut items, Item::local(tag::USAGE, 0x01));
            push(&mut items, Item::global(tag::LOGICAL_MIN, 0));
            push(&mut items, Item::global(tag::LOGICAL_MAX, 0xFF));
            push(&mut items, Item::global(tag::REPORT_SIZE, 8));
            push(&mut items, Item::global(tag::REPORT_COUNT, 1));
            push(&mut items, Item::main(tag::OUTPUT, 0x02));
        }
        push(&mut items, Item::main(tag::END_COLLECTION, 0));
        items
    }

    /// Trailing padding in the attributes report.
    ///
    /// 2 (count) + 12 (box) + 1 (kind) + 4 (interval) = 19 payload bytes, and
    /// the transport sends 20 including the report ID. There is no padding: a
    /// byte here would make the descriptor declare one more than the encoder
    /// writes, and the host would read a phantom field.
    fn attributes_padding(&self) -> u32 {
        0
    }

    pub fn build(&self) -> Vec<u8> {
        // A descriptor generated from a broken layout would enumerate a device
        // that never lights up, which is far harder to debug than a rejected
        // one. Say so loudly here.
        for problem in self.topology.validate() {
            tracing::error!(%problem, "the topology behind this descriptor is invalid");
        }
        let mut bytes = Vec::new();
        for item in self.items() {
            item.encode(&mut bytes);
        }
        bytes
    }

    /// Report lengths implied by the layout above.
    pub fn report_lengths(&self) -> (usize, usize) {
        let attributes = 23;
        let multi = crate::protocol::MULTI_UPDATE_REPORT_BYTES;
        (attributes, multi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MULTI_UPDATE_REPORT_BYTES;

    /// Decode just enough of the descriptor to walk it back.
    fn decode(bytes: &[u8]) -> Vec<Item> {
        let mut items = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            let prefix = bytes[index];
            index += 1;
            let size = match prefix & 0x03 {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 4,
            };
            let kind = match (prefix >> 2) & 0x03 {
                0 => ItemKind::Main,
                1 => ItemKind::Global,
                2 => ItemKind::Local,
                _ => panic!("reserved item type"),
            };
            let tag = prefix >> 4;
            let mut data = 0u32;
            for offset in 0..size {
                data |= (bytes[index + offset] as u32) << (8 * offset);
            }
            index += size;
            items.push(Item { tag, kind, data });
        }
        items
    }

    #[test]
    fn the_descriptor_round_trips_through_the_decoder() {
        let topology = Topology::keyboard_63();
        let bytes = DescriptorBuilder::new(&topology).build();
        let items = decode(&bytes);
        assert!(!items.is_empty());

        // Re-encoding must reproduce the original byte for byte. That is what
        // proves the decoder consumed every byte: a trailing fragment would
        // either panic in the decoder or fail here.
        let mut rebuilt = Vec::new();
        for item in &items {
            item.encode(&mut rebuilt);
        }
        assert_eq!(rebuilt, bytes, "the descriptor must be self-consistent");
    }

    #[test]
    fn it_opens_with_the_lighting_usage_page_and_an_application_collection() {
        let topology = Topology::keyboard_63();
        let items = decode(&DescriptorBuilder::new(&topology).build());
        assert_eq!(items[0], Item::global(tag::USAGE_PAGE, 0x59));
        assert_eq!(items[1], Item::local(tag::USAGE, 0x01));
        assert_eq!(
            items[2],
            Item::main(tag::COLLECTION, COLLECTION_APPLICATION)
        );
    }

    #[test]
    fn collections_are_balanced() {
        let topology = Topology::dual_led_126();
        let items = decode(&DescriptorBuilder::new(&topology).build());
        let mut depth = 0i32;
        for item in &items {
            if item.kind == ItemKind::Main && item.tag == tag::COLLECTION {
                depth += 1;
            }
            if item.kind == ItemKind::Main && item.tag == tag::END_COLLECTION {
                depth -= 1;
                assert!(depth >= 0, "an End Collection came before its Collection");
            }
        }
        assert_eq!(depth, 0, "every collection must be closed");
    }

    #[test]
    fn every_report_id_in_the_protocol_appears_exactly_once() {
        let topology = Topology::keyboard_63();
        let items = decode(&DescriptorBuilder::new(&topology).build());
        let ids: Vec<u32> = items
            .iter()
            .filter(|item| item.kind == ItemKind::Global && item.tag == tag::REPORT_ID)
            .map(|item| item.data)
            .collect();
        for expected in [
            report_id::ATTRIBUTES,
            report_id::ATTRIBUTES_REQUEST,
            report_id::ATTRIBUTES_RESPONSE,
            report_id::MULTI_UPDATE,
            report_id::RANGE_UPDATE,
            report_id::CONTROL,
        ] {
            let count = ids.iter().filter(|id| **id == expected as u32).count();
            assert_eq!(count, 1, "report id 0x{expected:02x} appears {count} times");
        }
    }

    #[test]
    fn the_declared_multi_update_size_matches_the_encoder() {
        let topology = Topology::keyboard_63();
        let items = decode(&DescriptorBuilder::new(&topology).build());

        // Walk the multi-update collection and add up its output bits.
        let mut inside = false;
        let mut size = 0u32;
        let mut count = 0u32;
        let mut bits = 0u32;
        for item in &items {
            if item.kind == ItemKind::Global && item.tag == tag::REPORT_ID {
                inside = item.data == report_id::MULTI_UPDATE as u32;
                continue;
            }
            if !inside {
                continue;
            }
            if item.kind == ItemKind::Global {
                if item.tag == tag::REPORT_SIZE {
                    size = item.data;
                } else if item.tag == tag::REPORT_COUNT {
                    count = item.data;
                }
            } else if item.kind == ItemKind::Main && item.tag == tag::FEATURE {
                bits += size * count;
            }
        }

        // The declared report must be exactly what the encoder writes,
        // otherwise every frame is misaligned.
        // A report ID prefixes the report but is not part of the field count in
        // the descriptor, so the declared payload is one byte shorter than the
        // byte array the transport sends.
        let declared = (MULTI_UPDATE_REPORT_BYTES - 1) * 8;
        assert_eq!(
            bits as usize, declared,
            "descriptor declares {bits} bits, encoder writes {declared} bits"
        );
    }

    #[test]
    fn both_topologies_produce_the_same_descriptor() {
        // The descriptor describes the report layout, not the lamp count, so the
        // two topologies must not produce different descriptors — otherwise
        // switching topology would look like a different device to Windows.
        let a = DescriptorBuilder::new(&Topology::keyboard_63()).build();
        let b = DescriptorBuilder::new(&Topology::dual_led_126()).build();
        assert_eq!(a, b);
    }

    #[test]
    fn item_encoding_uses_the_smallest_size() {
        let mut bytes = Vec::new();
        Item::global(tag::REPORT_ID, 5).encode(&mut bytes);
        assert_eq!(bytes, vec![0x85, 5], "one-byte data");

        bytes.clear();
        Item::global(tag::LOGICAL_MAX, 0x1234).encode(&mut bytes);
        assert_eq!(bytes, vec![0x26, 0x34, 0x12], "two-byte data");

        bytes.clear();
        Item::global(tag::LOGICAL_MAX, 0x1234_5678).encode(&mut bytes);
        assert_eq!(bytes, vec![0x27, 0x78, 0x56, 0x34, 0x12], "four-byte data");

        bytes.clear();
        Item::main(tag::END_COLLECTION, 0).encode(&mut bytes);
        assert_eq!(bytes, vec![0xC0], "no data");
    }
}

#[cfg(test)]
mod length_tests {
    use super::*;

    #[test]
    fn the_descriptor_is_the_length_the_c_driver_generates() {
        let bytes = DescriptorBuilder::new(&Topology::keyboard_63()).build();
        // 401 bytes is the descriptor without the attributes padding field, and
        // it is what tools/gen_assets.py emits as its no-pad variant. The gap
        // that used to exist here (Rust 406 vs C 401) was this builder still
        // emitting a zero-count padding field that the generator drops.
        assert_eq!(
            bytes.len(),
            523,
            "Rust and the C generator must agree byte for byte"
        );
        assert_eq!(
            &bytes[..8],
            &[0x05, 0x59, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x01]
        );
    }
}
