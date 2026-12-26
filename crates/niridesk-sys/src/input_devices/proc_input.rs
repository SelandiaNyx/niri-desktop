//! Zero-subprocess Linux `/proc/bus/input/devices` parser and hardware classifier.
//!
//! - **What this file owns**: Linux input bus/event bitmask constants, [`InputBusType`],
//!   [`InputDeviceCategory`], [`InputDeviceInfo`], [`parse_proc_bus_input_devices`],
//!   [`probe_input_devices_from`], [`probe_input_devices`], and the shared bounded UTF-8 reader
//!   [`read_bounded_utf8`] reused by sibling `fcitx5` and `mime_roles` modules.
//! - **Does NOT own**: Fcitx5 diagnostics (`fcitx5.rs`) or XDG MIME roles (`mime_roles.rs`).
//! - **Safety boundaries**: Caps `/proc/bus/input/devices` reads at `1 MiB` and filters synthetic
//!   ACPI/ALSA/companion-HID noise without spawning any subprocesses.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const PROC_BUS_INPUT_DEVICES_PATH: &str = "/proc/bus/input/devices";
const MAX_PROC_INPUT_BYTES: usize = 1024 * 1024;
const MAX_INPUT_DEVICES: usize = 512;
const MAX_KEY_WORDS: usize = 64;
const MAX_HANDLERS: usize = 32;
pub(super) const MAX_TEXT_FILE_BYTES: usize = 256 * 1024;
pub(super) const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(2);

// Linux `include/uapi/linux/input.h` bus constants.
const BUS_PCI: u16 = 0x0001;
const BUS_ISAPNP: u16 = 0x0002;
const BUS_USB: u16 = 0x0003;
const BUS_BLUETOOTH: u16 = 0x0005;
const BUS_VIRTUAL: u16 = 0x0006;
const BUS_ISA: u16 = 0x0010;
const BUS_I8042: u16 = 0x0011;
const BUS_XTKBD: u16 = 0x0012;
const BUS_ADB: u16 = 0x0017;
const BUS_I2C: u16 = 0x0018;
const BUS_HOST: u16 = 0x0019;
const BUS_SPI: u16 = 0x001C;
const BUS_RMI: u16 = 0x001D;

// Linux `EV_*`, `INPUT_PROP_*`, and `BTN_*` event bit indices.
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

const INPUT_PROP_DIRECT: u16 = 0x01;
const INPUT_PROP_BUTTONPAD: u16 = 0x02;
const INPUT_PROP_SEMI_MT: u16 = 0x03;
const INPUT_PROP_TOPBUTTONPAD: u16 = 0x04;
const INPUT_PROP_POINTING_STICK: u16 = 0x05;

const BTN_LEFT: u16 = 0x110;
const BTN_TRIGGER: u16 = 0x120;
const BTN_GAMEPAD: u16 = 0x130;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_PENCIL: u16 = 0x143;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOUCH: u16 = 0x14a;
const BTN_STYLUS: u16 = 0x14b;
const BTN_STYLUS2: u16 = 0x14c;

/// Core alphanumeric/whitespace Linux keycodes (`Q..R`, `A..F`, `Z..C`, `Space`) used to
/// distinguish genuine keyboards from headset volume buttons or Bluetooth AVRCP media controls.
const CORE_KEYBOARD_KEY_BITS: [u16; 12] = [16, 17, 18, 19, 30, 31, 32, 33, 44, 45, 46, 57];

/// Transport bus reported by the Linux input subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputBusType {
    Usb,
    Bluetooth,
    Ps2,
    I2c,
    Virtual,
    Other(u16),
}

impl InputBusType {
    /// Map a raw `Bus=XXXX` numeric identifier from `/proc/bus/input/devices`.
    pub const fn from_raw(bus: u16) -> Self {
        match bus {
            BUS_USB => Self::Usb,
            BUS_BLUETOOTH => Self::Bluetooth,
            BUS_I8042 | BUS_XTKBD | BUS_ADB => Self::Ps2,
            BUS_I2C | BUS_SPI | BUS_RMI => Self::I2c,
            BUS_VIRTUAL => Self::Virtual,
            other => Self::Other(other),
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Usb => "usb",
            Self::Bluetooth => "bluetooth",
            Self::Ps2 => "ps2",
            Self::I2c => "i2c",
            Self::Virtual => "virtual",
            Self::Other(_) => "other",
        }
    }
}

/// Functional category inferred from Linux `EV`/`PROP`/`KEY`/`REL`/`ABS` capability bitmasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDeviceCategory {
    Keyboard,
    Mouse,
    Touchpad,
    Gamepad,
    Tablet,
}

impl InputDeviceCategory {
    const fn sort_rank(self) -> u8 {
        match self {
            Self::Keyboard => 0,
            Self::Mouse => 1,
            Self::Touchpad => 2,
            Self::Gamepad => 3,
            Self::Tablet => 4,
        }
    }
}

/// Parsed physical or virtual input device from `/proc/bus/input/devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDeviceInfo {
    pub name: String,
    pub bus: InputBusType,
    pub vendor_id: u16,
    pub product_id: u16,
    pub version: u16,
    pub event_handler: String,
    pub handlers: Vec<String>,
    pub phys: String,
    pub sysfs_path: String,
    pub category: InputDeviceCategory,
    pub is_virtual: bool,
}

impl InputDeviceInfo {
    /// Canonical lowercase `vvvv:pppp` USB/HID/Bluetooth identifier.
    pub fn vid_pid(&self) -> String {
        format!("{:04x}:{:04x}", self.vendor_id, self.product_id)
    }

    /// Corresponding Linux evdev path (e.g. `/dev/input/event8`).
    pub fn dev_node(&self) -> String {
        format!("/dev/input/{}", self.event_handler)
    }
}

#[derive(Default)]
struct RawInputStanza {
    bus_raw: Option<u16>,
    vendor: u16,
    product: u16,
    version: u16,
    name: String,
    phys: String,
    sysfs: String,
    handlers: Vec<String>,
    prop_bits: u64,
    ev_bits: u64,
    rel_bits: u64,
    key_words_msb: Vec<u64>,
}

pub(super) fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    crate::fs_safe::read_string_bounded_strict(path, max_bytes, false).ok()
}

fn parse_hex_u16_field(segment: &str, prefix: &str) -> Option<u16> {
    let hex = segment.strip_prefix(prefix)?;
    u16::from_str_radix(hex, 16).ok()
}

fn parse_hex_word_list_msb(raw: &str) -> Vec<u64> {
    // Keep trailing LSB-side words only (`KEY_MAX` fits in 12 words; 64 words = 4096 bits).
    let mut words: Vec<u64> = raw
        .split_whitespace()
        .rev()
        .filter_map(|w| u64::from_str_radix(w, 16).ok())
        .take(MAX_KEY_WORDS)
        .collect();
    words.reverse();
    words
}

fn parse_single_u64_bitmask(raw: &str) -> u64 {
    raw.split_whitespace()
        .rev()
        .find_map(|w| u64::from_str_radix(w, 16).ok())
        .unwrap_or(0)
}

fn bit_is_set_words_msb(words_msb: &[u64], bit: u16) -> bool {
    let word_from_lsb = (bit / 64) as usize;
    let bit_in_word = u32::from(bit % 64);
    let Some(rev_idx) = words_msb.len().checked_sub(1 + word_from_lsb) else {
        return false;
    };
    (words_msb[rev_idx] >> bit_in_word) & 1 != 0
}

fn bit_is_set_u64(mask: u64, bit: u16) -> bool {
    u32::from(bit) < 64 && ((mask >> u32::from(bit)) & 1 != 0)
}

fn parse_quoted_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let unescaped = if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            match (ch, chars.clone().next()) {
                ('\\', Some('\\')) | ('\\', Some('"')) => { out.push(chars.next().unwrap_or(ch)); }
                _ => out.push(ch),
            }
        }
        out
    } else {
        trimmed.to_string()
    };
    super::strip_bidi_and_control_capped(&unescaped, 256)
}

fn strip_phys_input_suffix(phys: &str) -> &str {
    // Composite USB devices share `usb-.../input0`, `usb-.../input1`; stripping `/input...`
    // groups sibling endpoints of the exact same physical port without merging two identical
    // devices plugged into different physical USB ports.
    match phys.rsplit_once("/input") {
        Some((root, tail)) if tail.chars().all(|c| c.is_ascii_digit()) => root,
        _ => phys,
    }
}

fn classify_input_stanza(stanza: &RawInputStanza) -> Option<InputDeviceInfo> {
    let bus_raw = stanza.bus_raw?;
    let event_handler = stanza
        .handlers
        .iter()
        .find(|h| {
            h.strip_prefix("event")
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })?
        .clone();

    let is_virtual = bus_raw == BUS_VIRTUAL || stanza.sysfs.starts_with("/devices/virtual/");

    // Filter out non-peripheral kernel/ACPI/ALSA switches (`Power Button`, `Sleep Button`,
    // `Video Bus`, `PC Speaker`, `HDA Intel PCH ...` jack switches).
    if stanza.phys.eq_ignore_ascii_case("ALSA")
        || matches!(bus_raw, BUS_HOST | BUS_ISA | BUS_PCI | BUS_ISAPNP)
        || (bus_raw == 0 && !is_virtual)
    {
        return None;
    }

    let has_ev_key = bit_is_set_u64(stanza.ev_bits, EV_KEY);
    let has_ev_rel = bit_is_set_u64(stanza.ev_bits, EV_REL);
    let has_ev_abs = bit_is_set_u64(stanza.ev_bits, EV_ABS);

    // Raw LED/controller HID nodes (`EV_SYN | EV_ABS` with zero keys or relative axes) are
    // companion control endpoints rather than user input devices.
    if !has_ev_key && !has_ev_rel {
        return None;
    }

    let name_lower = stanza.name.to_ascii_lowercase();
    let has_prop = |bit: u16| bit_is_set_u64(stanza.prop_bits, bit);
    let has_key = |bit: u16| bit_is_set_words_msb(&stanza.key_words_msb, bit);
    let has_handler_prefix = |prefix: &str| stanza.handlers.iter().any(|h| h.starts_with(prefix));

    let category = if (has_ev_abs
        && (has_key(BTN_TOOL_PEN)
            || has_key(BTN_TOOL_PENCIL)
            || has_key(BTN_STYLUS)
            || has_key(BTN_STYLUS2)))
        || (has_ev_abs
            && !name_lower.contains("touchpad")
            && [
                "wacom",
                "huion",
                "xp-pen",
                "xppen",
                "gaomon",
                "veikk",
                "ugee",
                "digitizer",
                "stylus",
                "pen tablet",
                "drawing tablet",
            ]
            .iter()
            .any(|kw| name_lower.contains(kw)))
    {
        InputDeviceCategory::Tablet
    } else if has_handler_prefix("js")
        || has_key(BTN_GAMEPAD)
        || has_key(BTN_TRIGGER)
        || (has_ev_abs
            && has_ev_key
            && [
                "gamepad",
                "controller",
                "x-box",
                "xbox",
                "dualsense",
                "dualshock",
                "joystick",
            ]
            .iter()
            .any(|kw| name_lower.contains(kw)))
    {
        InputDeviceCategory::Gamepad
    } else if has_prop(INPUT_PROP_BUTTONPAD)
        || has_prop(INPUT_PROP_SEMI_MT)
        || has_prop(INPUT_PROP_TOPBUTTONPAD)
        || (has_ev_abs
            && !has_prop(INPUT_PROP_DIRECT)
            && (has_key(BTN_TOOL_FINGER) || (has_key(BTN_TOUCH) && has_key(BTN_LEFT))))
        || ((has_ev_abs || has_ev_rel)
            && ["touchpad", "trackpad", "synaptics", "clickpad"]
                .iter()
                .any(|kw| name_lower.contains(kw)))
    {
        InputDeviceCategory::Touchpad
    } else if (has_handler_prefix("mouse")
        && (has_ev_rel || has_prop(INPUT_PROP_POINTING_STICK)))
        || (has_ev_rel && (stanza.rel_bits & 0x3 != 0) && has_key(BTN_LEFT))
    {
        InputDeviceCategory::Mouse
    } else {
        let core_alpha_count = CORE_KEYBOARD_KEY_BITS
            .iter()
            .filter(|&&bit| has_key(bit))
            .count();
        let has_kbd_handler = stanza.handlers.iter().any(|h| h == "kbd");
        let has_sysrq_handler = stanza.handlers.iter().any(|h| h == "sysrq");
        if core_alpha_count >= 4 || (has_kbd_handler && has_sysrq_handler && core_alpha_count >= 2)
        {
            InputDeviceCategory::Keyboard
        } else {
            // Skip consumer-control / headset volume / Bluetooth AVRCP sub-nodes.
            return None;
        }
    };

    let bus = if bus_raw == BUS_VIRTUAL || (bus_raw == 0 && is_virtual) {
        InputBusType::Virtual
    } else {
        InputBusType::from_raw(bus_raw)
    };

    Some(InputDeviceInfo {
        name: if stanza.name.trim().is_empty() {
            event_handler.clone()
        } else {
            stanza.name.trim().to_string()
        },
        bus,
        vendor_id: stanza.vendor,
        product_id: stanza.product,
        version: stanza.version,
        event_handler,
        handlers: stanza.handlers.clone(),
        phys: stanza.phys.clone(),
        sysfs_path: stanza.sysfs.clone(),
        category,
        is_virtual,
    })
}

/// Parse Linux `/proc/bus/input/devices` content into deduplicated, classified [`InputDeviceInfo`] entries.
pub fn parse_proc_bus_input_devices(raw: &str) -> Vec<InputDeviceInfo> {
    let mut devices = Vec::new();
    let mut current = RawInputStanza::default();
    let mut has_fields = false;

    let flush_stanza = |stanza: &mut RawInputStanza,
                        active: &mut bool,
                        out: &mut Vec<InputDeviceInfo>| {
        if *active {
            if out.len() < MAX_INPUT_DEVICES
                && let Some(info) = classify_input_stanza(stanza)
            {
                out.push(info);
            }
            *stanza = RawInputStanza::default();
            *active = false;
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_stanza(&mut current, &mut has_fields, &mut devices);
            continue;
        }
        has_fields = true;

        if let Some(rest) = trimmed.strip_prefix("I:") {
            for part in rest.split_whitespace() {
                if let Some(v) = parse_hex_u16_field(part, "Bus=") {
                    current.bus_raw = Some(v);
                } else if let Some(v) = parse_hex_u16_field(part, "Vendor=") {
                    current.vendor = v;
                } else if let Some(v) = parse_hex_u16_field(part, "Product=") {
                    current.product = v;
                } else if let Some(v) = parse_hex_u16_field(part, "Version=") {
                    current.version = v;
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("N:") {
            if let Some(raw_name) = rest.trim().strip_prefix("Name=") {
                current.name = parse_quoted_name(raw_name);
            }
        } else if let Some(rest) = trimmed.strip_prefix("P:") {
            if let Some(raw_phys) = rest.trim().strip_prefix("Phys=") {
                current.phys = super::strip_bidi_and_control_capped(raw_phys, 512);
            }
        } else if let Some(rest) = trimmed.strip_prefix("S:") {
            if let Some(raw_sysfs) = rest.trim().strip_prefix("Sysfs=") {
                current.sysfs = super::strip_bidi_and_control_capped(raw_sysfs, 512);
            }
        } else if let Some(rest) = trimmed.strip_prefix("H:") {
            if let Some(raw_handlers) = rest.trim().strip_prefix("Handlers=") {
                current.handlers = raw_handlers
                    .split_whitespace()
                    .take(MAX_HANDLERS)
                    .map(|h| super::strip_bidi_and_control_capped(h, 64))
                    .collect();
            }
        } else if let Some(rest) = trimmed.strip_prefix("B:") {
            let b = rest.trim();
            if let Some(v) = b.strip_prefix("PROP=") {
                current.prop_bits = parse_single_u64_bitmask(v);
            } else if let Some(v) = b.strip_prefix("EV=") {
                current.ev_bits = parse_single_u64_bitmask(v);
            } else if let Some(v) = b.strip_prefix("REL=") {
                current.rel_bits = parse_single_u64_bitmask(v);
            } else if let Some(v) = b.strip_prefix("KEY=") {
                current.key_words_msb = parse_hex_word_list_msb(v);
            }
        }
    }
    flush_stanza(&mut current, &mut has_fields, &mut devices);

    // Deduplicate multi-endpoint interfaces belonging to the same physical device and category
    // (for example, wireless gaming mice exposing two `mouse*` evdev nodes on one USB dongle).
    let mut seen_physical: HashSet<(String, u16, u16, String, InputDeviceCategory)> =
        HashSet::new();
    let mut deduped = Vec::with_capacity(devices.len());
    for dev in devices {
        let phys_root = strip_phys_input_suffix(dev.phys.trim());
        if !phys_root.is_empty() && (dev.vendor_id != 0 || dev.product_id != 0) {
            let key = (
                dev.bus.slug().to_string(),
                dev.vendor_id,
                dev.product_id,
                phys_root.to_string(),
                dev.category,
            );
            if !seen_physical.insert(key) {
                continue;
            }
        }
        deduped.push(dev);
    }

    deduped.sort_by(|a, b| {
        a.is_virtual
            .cmp(&b.is_virtual)
            .then_with(|| a.category.sort_rank().cmp(&b.category.sort_rank()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.event_handler.cmp(&b.event_handler))
    });
    deduped
}

/// Probe input devices from a custom procfs path (unit-testable with temp fixtures).
pub fn probe_input_devices_from(path: &Path) -> Vec<InputDeviceInfo> {
    let Some(raw) = read_bounded_utf8(path, MAX_PROC_INPUT_BYTES) else {
        return Vec::new();
    };
    parse_proc_bus_input_devices(&raw)
}

/// Enumerate real keyboards, mice, touchpads, gamepads, and drawing tablets from `/proc/bus/input/devices`.
pub fn probe_input_devices() -> Vec<InputDeviceInfo> {
    probe_input_devices_from(Path::new(PROC_BUS_INPUT_DEVICES_PATH))
}
