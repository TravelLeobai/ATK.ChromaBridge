//! The two LampArrays this project can expose, and the geometry behind them.
//!
//! Coordinates are micrometres — the unit HID Lighting uses — with the origin at
//! the top-left corner of the device, X to the right, Y down, Z toward the user.
//!
//! A physical board has 63 keys and 126 LEDs (two per key). Chroma Studio is a
//! 2D canvas built for one light per key, so the two are not the same device:
//!
//! * [`Topology::keyboard_63`] exposes one lamp per key. This is what the standard
//!   path uses, because it is the shape a keyboard effect expects.
//! * [`Topology::dual_led_126`] exposes both LEDs per key as separate lamps at
//!   slightly different heights. A host that just draws a rectangle will show a
//!   doubled row of lights, which may look wrong in Studio — that is why it is
//!   the experimental one and why switching to it is explicit.

use serde::{Deserialize, Serialize};

/// One lamp position and its purpose bits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lamp {
    /// 0..lamp_count, dense and stable.
    pub id: u16,
    /// Micrometres from the device origin.
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// `purpose::` bits.
    pub purposes: u16,
    /// HID keyboard usage this lamp belongs to, when it belongs to one.
    pub input_binding: Option<u16>,
    /// Which key of the physical board this lamp sits on.
    pub key_index: usize,
    /// True for the upper of a key's two LEDs.
    pub upper: bool,
}

/// Which layout a device exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TopologyKind {
    /// One lamp per key. What Chroma Studio expects from a keyboard.
    Keyboard63,
    /// One lamp per physical LED. Experimental.
    DualLed126,
}

impl TopologyKind {
    pub fn lamp_count(self) -> usize {
        match self {
            TopologyKind::Keyboard63 => 63,
            TopologyKind::DualLed126 => 126,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TopologyKind::Keyboard63 => "63-key standard",
            TopologyKind::DualLed126 => "126-LED dual (experimental)",
        }
    }

    pub fn all() -> [TopologyKind; 2] {
        [TopologyKind::Keyboard63, TopologyKind::DualLed126]
    }
}

/// A complete LampArray description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Topology {
    pub kind: TopologyKind,
    pub lamps: Vec<Lamp>,
    /// Bounding box in micrometres.
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    /// `MinUpdateIntervalInMicroseconds`.
    pub min_update_interval_us: u32,
    /// `LampArrayKind`, normally `kind::KEYBOARD`.
    pub array_kind: u8,
}

/// Row widths of the physical board, top to bottom. 14+14+13+13+9 = 63.
const ROW_WIDTHS: [usize; 5] = [14, 14, 13, 13, 9];

/// A 63-key 60% board: 315 mm wide, 130 mm tall, 20 mm deep.
const BOARD_WIDTH_UM: i32 = 315_000;
const BOARD_HEIGHT_UM: i32 = 130_000;
const BOARD_DEPTH_UM: i32 = 20_000;

/// 30 Hz is what the one real keyboard on this machine reports, and it is the
/// rate a key backlight actually needs.
const MIN_UPDATE_INTERVAL_US: u32 = 33_333;

/// Up/down separation inside one key, in micrometres. Small enough that the two
/// lamps read as one key from a distance, large enough that a host sorts them
/// into the right order on the Y axis.
const LED_SEPARATION_UM: i32 = 4_000;

/// HID keyboard usage for a printable key, when it has one.
///
/// Only the keys with a stable usage are filled in; modifiers, Fn and the arrow
/// cluster carry `None`, which the spec allows (an input binding is optional).
fn keyboard_usage(label: &str) -> Option<u16> {
    let bytes = label.as_bytes();
    if bytes.len() == 1 {
        let ch = bytes[0];
        // a-z
        if ch.is_ascii_lowercase() {
            return Some(0x04 + (ch - b'a') as u16);
        }
        // 1-9 then 0, as the HID table orders them.
        if ch.is_ascii_digit() {
            let digit = ch - b'0';
            return Some(if digit == 0 {
                0x27
            } else {
                0x1E + (digit as u16 - 1)
            });
        }
        // Space.
        if ch == b' ' {
            return Some(0x2C);
        }
    }
    match label {
        "Esc" => Some(0x29),
        "Tab" => Some(0x2B),
        "Caps" => Some(0x39),
        "Enter" => Some(0x28),
        "Backspace" => Some(0x2A),
        "Shift" => Some(0xE1),
        "Ctrl" => Some(0xE0),
        "Win" => Some(0xE3),
        "Alt" => Some(0xE2),
        _ => None,
    }
}

fn row_labels() -> [Vec<&'static str>; 5] {
    [
        vec![
            "Esc",
            "1",
            "2",
            "3",
            "4",
            "5",
            "6",
            "7",
            "8",
            "9",
            "0",
            "-",
            "=",
            "Backspace",
        ],
        vec![
            "Tab", "q", "w", "e", "r", "t", "y", "u", "i", "o", "p", "[", "]", "\\",
        ],
        vec![
            "Caps", "a", "s", "d", "f", "g", "h", "j", "k", "l", ";", "'", "Enter",
        ],
        vec![
            "Shift", "z", "x", "c", "v", "b", "n", "m", ",", ".", "/", "Shift", "Up",
        ],
        vec![
            "Ctrl", "Win", "Alt", "Space", "Alt", "Fn", "Left", "Down", "Right",
        ],
    ]
}

impl Topology {
    /// One lamp per key, centred in its key.
    pub fn keyboard_63() -> Self {
        let mut lamps = Vec::with_capacity(63);
        let mut id = 0u16;

        let mut y = 0;
        let row_height = BOARD_HEIGHT_UM / ROW_WIDTHS.len() as i32;
        for (row, width) in ROW_WIDTHS.iter().enumerate() {
            let labels = row_labels();
            let key_width = BOARD_WIDTH_UM / *width as i32;
            for col in 0..*width {
                let label = labels
                    .get(row)
                    .and_then(|l| l.get(col).copied())
                    .unwrap_or("?");
                lamps.push(Lamp {
                    id,
                    x: key_width * col as i32 + key_width / 2,
                    y: y + row_height / 2,
                    z: 0,
                    purposes: super::purpose::KEY_BACKLIGHT,
                    input_binding: keyboard_usage(label),
                    key_index: id as usize,
                    upper: true,
                });
                id += 1;
            }
            y += row_height;
        }

        Self {
            kind: TopologyKind::Keyboard63,
            lamps,
            width: BOARD_WIDTH_UM,
            height: BOARD_HEIGHT_UM,
            depth: BOARD_DEPTH_UM,
            min_update_interval_us: MIN_UPDATE_INTERVAL_US,
            array_kind: super::kind::KEYBOARD,
        }
    }

    /// Both LEDs of every key as separate lamps.
    ///
    /// Lamp `2i` is the upper LED of key `i`, `2i+1` the lower. That ordering is
    /// an assumption about the hardware and is recorded as such: it is the same
    /// assumption the ATK device model makes, so when the board arrives one
    /// calibration run corrects both.
    pub fn dual_led_126() -> Self {
        let keys = Self::keyboard_63();
        let mut lamps = Vec::with_capacity(126);
        for key in &keys.lamps {
            for upper in [true, false] {
                let id = lamps.len() as u16;
                let offset = if upper {
                    -LED_SEPARATION_UM / 2
                } else {
                    LED_SEPARATION_UM / 2
                };
                lamps.push(Lamp {
                    id,
                    x: key.x,
                    y: key.y + offset,
                    z: 0,
                    purposes: super::purpose::KEY_BACKLIGHT,
                    input_binding: key.input_binding,
                    key_index: key.key_index,
                    upper,
                });
            }
        }

        Self {
            kind: TopologyKind::DualLed126,
            lamps,
            width: keys.width,
            height: keys.height,
            depth: keys.depth,
            min_update_interval_us: MIN_UPDATE_INTERVAL_US,
            array_kind: super::kind::KEYBOARD,
        }
    }

    pub fn for_kind(kind: TopologyKind) -> Self {
        match kind {
            TopologyKind::Keyboard63 => Self::keyboard_63(),
            TopologyKind::DualLed126 => Self::dual_led_126(),
        }
    }

    pub fn lamp_count(&self) -> usize {
        self.lamps.len()
    }

    /// Lamps of one physical key, upper first.
    pub fn lamps_of_key(&self, key_index: usize) -> Vec<&Lamp> {
        let mut lamps: Vec<&Lamp> = self
            .lamps
            .iter()
            .filter(|lamp| lamp.key_index == key_index)
            .collect();
        lamps.sort_by_key(|lamp| !lamp.upper);
        lamps
    }

    /// Structural checks a device must satisfy before it is exposed.
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();

        if self.lamps.len() != self.kind.lamp_count() {
            problems.push(format!(
                "{} lamps, expected {} for {}",
                self.lamps.len(),
                self.kind.lamp_count(),
                self.kind.label()
            ));
        }

        for (index, lamp) in self.lamps.iter().enumerate() {
            if lamp.id as usize != index {
                problems.push(format!("lamp {index} carries id {}", lamp.id));
            }
            if lamp.x < 0 || lamp.x > self.width {
                problems.push(format!(
                    "lamp {index} x={} outside 0..{}",
                    lamp.x, self.width
                ));
            }
            if lamp.y < 0 || lamp.y > self.height {
                problems.push(format!(
                    "lamp {index} y={} outside 0..{}",
                    lamp.y, self.height
                ));
            }
            if lamp.purposes == 0 {
                problems.push(format!("lamp {index} has no purpose bits"));
            }
        }

        if self.width <= 0 || self.height <= 0 || self.depth <= 0 {
            problems.push("the bounding box must be a positive offset from the origin".into());
        }
        if self.min_update_interval_us == 0 {
            problems.push("MinUpdateIntervalInMicroseconds must be non-zero".into());
        }

        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_topology_is_63_lamps_and_valid() {
        let topology = Topology::keyboard_63();
        assert_eq!(topology.lamp_count(), 63);
        assert!(topology.validate().is_empty(), "{:?}", topology.validate());
    }

    #[test]
    fn the_dual_topology_is_126_lamps_and_valid() {
        let topology = Topology::dual_led_126();
        assert_eq!(topology.lamp_count(), 126);
        assert!(topology.validate().is_empty(), "{:?}", topology.validate());
    }

    #[test]
    fn every_lamp_id_is_dense_and_matches_its_index() {
        for kind in TopologyKind::all() {
            let topology = Topology::for_kind(kind);
            for (index, lamp) in topology.lamps.iter().enumerate() {
                assert_eq!(lamp.id as usize, index, "{} lamp {index}", kind.label());
            }
        }
    }

    #[test]
    fn the_dual_layout_gives_each_key_two_lamps_upper_first() {
        let topology = Topology::dual_led_126();
        let key = topology.lamps_of_key(10);
        assert_eq!(key.len(), 2);
        assert!(key[0].upper, "the first lamp of a key is the upper one");
        assert!(!key[1].upper);
        assert!(key[0].y < key[1].y, "upper sits above lower");
        assert_eq!(key[0].x, key[1].x, "both are centred on the key");
    }

    #[test]
    fn dual_lamps_inherit_the_keys_input_binding() {
        let keys = Topology::keyboard_63();
        let dual = Topology::dual_led_126();
        for key in &keys.lamps {
            let pair = dual.lamps_of_key(key.key_index);
            for lamp in pair {
                assert_eq!(lamp.input_binding, key.input_binding);
            }
        }
    }

    #[test]
    fn letters_and_digits_get_hid_bindings_that_match_the_table() {
        assert_eq!(keyboard_usage("a"), Some(0x04));
        assert_eq!(keyboard_usage("z"), Some(0x1D));
        assert_eq!(keyboard_usage("1"), Some(0x1E));
        assert_eq!(keyboard_usage("0"), Some(0x27));
        assert_eq!(keyboard_usage(" "), Some(0x2C));
        assert_eq!(keyboard_usage("Esc"), Some(0x29));
        assert_eq!(keyboard_usage("Fn"), None, "Fn has no HID usage");
    }

    #[test]
    fn lamps_sit_inside_the_bounding_box() {
        let topology = Topology::keyboard_63();
        for lamp in &topology.lamps {
            assert!(lamp.x >= 0 && lamp.x <= topology.width, "x {}", lamp.x);
            assert!(lamp.y >= 0 && lamp.y <= topology.height, "y {}", lamp.y);
        }
    }

    #[test]
    fn a_broken_topology_reports_the_problem_instead_of_panicking() {
        let mut topology = Topology::keyboard_63();
        topology.lamps.pop();
        let problems = topology.validate();
        assert!(
            problems.iter().any(|p| p.contains("62 lamps")),
            "{problems:?}"
        );

        let mut topology = Topology::keyboard_63();
        topology.lamps[3].x = -1;
        assert!(topology
            .validate()
            .iter()
            .any(|problem| problem.contains("outside")));
    }
}
