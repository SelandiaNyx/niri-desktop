//! Universal `x86_64` Arch Linux Input Hardware Inspector, Fcitx5 Live Diagnostics & Safe Restart,
//! and Extended XDG MIME Default Applications (`input_devices`).
//!
//! - **What this file owns**:
//!   1. Zero-subprocess Linux `/proc/bus/input/devices` parser & hardware inspector
//!      ([`parse_proc_bus_input_devices`], [`probe_input_devices`], [`probe_input_devices_from`])
//!      classifying physical and virtual keyboards, mice, touchpads, gamepads/controllers, and
//!      drawing tablets while filtering synthetic ACPI/ALSA/companion-HID noise.
//!   2. Live `Fcitx5` input method diagnostics (`~/.config/fcitx5/profile` INI parser, `/proc` PID
//!      probe matching current UID) plus safe detached restart ([`restart_fcitx5`]) and
//!      preferences launcher ([`open_fcitx5_config`]).
//!   3. Extended XDG MIME default application roles ([`ExtendedMimeRole`]: Image Viewer, Video
//!      Player, Audio Player, PDF Viewer, Archive Manager) with `.desktop` `MimeType=` matching and
//!      concurrent `xdg-mime` query/set helpers ([`query_extended_default_apps`],
//!      [`set_extended_default_app`]).
//! - **Explicitly does NOT touch**: Never alters `system_ops::kdl_and_prefs::DefaultAppRole`,
//!   never writes `/etc`, never executes `pkexec`, never renders GTK UI, and never runs mutating
//!   commands inside unit tests or read-only probes.
//! - **Fault-isolation & safety boundaries**: Caps `/proc/bus/input/devices` reads at `1 MiB` and
//!   profile/desktop reads at `256 KiB`; skips symlinks where appropriate; validates `.desktop` IDs
//!   against path traversal; enforces timeouts on `xdg-mime`, `systemctl`, and `fcitx5` spawns;
//!   and degrades cleanly when `fcitx5`, `fcitx5-configtool`, or `xdg-mime` are absent.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::task::JoinSet;

use crate::system_ops::{SystemOpsError, command_in_path};

const PROC_BUS_INPUT_DEVICES_PATH: &str = "/proc/bus/input/devices";
const PROC_ROOT_PATH: &str = "/proc";
const MAX_PROC_INPUT_BYTES: usize = 1024 * 1024;
const MAX_TEXT_FILE_BYTES: usize = 256 * 1024;
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(2);
const FCITX5_RESTART_TIMEOUT: Duration = Duration::from_secs(4);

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

// ============================================================================
// 1. Dynamic Input Hardware Inspector (`/proc/bus/input/devices`)
// ============================================================================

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

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
    }
    String::from_utf8(buf).ok()
}

fn parse_hex_u16_field(segment: &str, prefix: &str) -> Option<u16> {
    let hex = segment.strip_prefix(prefix)?;
    u16::from_str_radix(hex, 16).ok()
}

fn parse_hex_word_list_msb(raw: &str) -> Vec<u64> {
    raw.split_whitespace()
        .filter_map(|w| u64::from_str_radix(w, 16).ok())
        .collect()
}

fn parse_single_u64_bitmask(raw: &str) -> u64 {
    parse_hex_word_list_msb(raw).last().copied().unwrap_or(0)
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
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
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
        if core_alpha_count >= 4 || (has_kbd_handler && has_sysrq_handler && core_alpha_count >= 2) {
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
            if let Some(info) = classify_input_stanza(stanza) {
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
                current.phys = raw_phys.trim().to_string();
            }
        } else if let Some(rest) = trimmed.strip_prefix("S:") {
            if let Some(raw_sysfs) = rest.trim().strip_prefix("Sysfs=") {
                current.sysfs = raw_sysfs.trim().to_string();
            }
        } else if let Some(rest) = trimmed.strip_prefix("H:") {
            if let Some(raw_handlers) = rest.trim().strip_prefix("Handlers=") {
                current.handlers = raw_handlers
                    .split_whitespace()
                    .map(ToOwned::to_owned)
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
    let mut seen_physical: HashSet<(String, u16, u16, String, InputDeviceCategory)> = HashSet::new();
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

// ============================================================================
// 2. Fcitx5 Live Diagnostics & Safe Restart
// ============================================================================

/// Single configured input method entry inside a Fcitx5 profile group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5InputMethodItem {
    pub name: String,
    pub layout: Option<String>,
}

/// One profile group (`[Groups/N]`) from `~/.config/fcitx5/profile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5GroupInfo {
    pub group_name: String,
    pub default_layout: Option<String>,
    pub default_im: Option<String>,
    pub items: Vec<Fcitx5InputMethodItem>,
}

/// Parsed summary of `~/.config/fcitx5/profile`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5ProfileSummary {
    pub active_group: Option<String>,
    pub default_layout: Option<String>,
    pub default_im: Option<String>,
    pub configured_ims: Vec<String>,
    pub groups: Vec<Fcitx5GroupInfo>,
}

/// Live Fcitx5 installation, running daemon PID, profile IMs, and session environment status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fcitx5Diagnostics {
    pub binary_installed: bool,
    pub configtool_installed: bool,
    pub running_pid: Option<u32>,
    pub profile_path: PathBuf,
    pub profile_exists: bool,
    pub profile: Fcitx5ProfileSummary,
    pub env_xmodifiers: Option<String>,
    pub env_gtk_im_module: Option<String>,
    pub env_qt_im_module: Option<String>,
}

#[derive(Default)]
struct RawFcitxGroup {
    name: Option<String>,
    default_layout: Option<String>,
    default_im: Option<String>,
    items: BTreeMap<(u32, String), (Option<String>, Option<String>)>,
}

fn parse_ordered_index(key: &str) -> (u32, String) {
    match key.trim().parse::<u32>() {
        Ok(n) => (n, String::new()),
        Err(_) => (u32::MAX, key.trim().to_string()),
    }
}

/// Parse `~/.config/fcitx5/profile` INI content gracefully.
pub fn parse_fcitx5_profile(raw: &str) -> Fcitx5ProfileSummary {
    let mut raw_groups: BTreeMap<(u32, String), RawFcitxGroup> = BTreeMap::new();
    let mut group_order: BTreeMap<(u32, String), String> = BTreeMap::new();

    #[derive(Clone)]
    enum Section {
        None,
        Group((u32, String)),
        GroupItem((u32, String), (u32, String)),
        GroupOrder,
    }

    let mut section = Section::None;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1];
            if header == "GroupOrder" {
                section = Section::GroupOrder;
            } else if let Some(rest) = header.strip_prefix("Groups/") {
                if let Some((g_str, i_str)) = rest.split_once("/Items/") {
                    section = Section::GroupItem(
                        parse_ordered_index(g_str),
                        parse_ordered_index(i_str),
                    );
                } else if !rest.contains('/') {
                    section = Section::Group(parse_ordered_index(rest));
                } else {
                    section = Section::None;
                }
            } else {
                section = Section::None;
            }
            continue;
        }

        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        match &section {
            Section::None => {}
            Section::GroupOrder => {
                if !val.is_empty() {
                    group_order.insert(parse_ordered_index(key), val.to_string());
                }
            }
            Section::Group(g_key) => {
                let entry = raw_groups.entry(g_key.clone()).or_default();
                match key {
                    "Name" if !val.is_empty() => entry.name = Some(val.to_string()),
                    "Default Layout" if !val.is_empty() => {
                        entry.default_layout = Some(val.to_string());
                    }
                    "DefaultIM" if !val.is_empty() => entry.default_im = Some(val.to_string()),
                    _ => {}
                }
            }
            Section::GroupItem(g_key, i_key) => {
                let g_entry = raw_groups.entry(g_key.clone()).or_default();
                let item_entry = g_entry.items.entry(i_key.clone()).or_insert((None, None));
                match key {
                    "Name" if !val.is_empty() => item_entry.0 = Some(val.to_string()),
                    "Layout" if !val.is_empty() => item_entry.1 = Some(val.to_string()),
                    _ => {}
                }
            }
        }
    }

    let mut groups: Vec<Fcitx5GroupInfo> = raw_groups
        .into_iter()
        .map(|((_, fallback), g)| {
            let items = g
                .items
                .into_values()
                .filter_map(|(name_opt, layout)| {
                    name_opt.map(|name| Fcitx5InputMethodItem { name, layout })
                })
                .collect();
            Fcitx5GroupInfo {
                group_name: g.name.unwrap_or(fallback),
                default_layout: g.default_layout,
                default_im: g.default_im,
                items,
            }
        })
        .collect();

    if !group_order.is_empty() {
        let ordered_names: Vec<String> = group_order.into_values().collect();
        groups.sort_by_key(|g| {
            ordered_names
                .iter()
                .position(|n| n == &g.group_name)
                .unwrap_or(usize::MAX)
        });
    }

    let active_group = groups.first().map(|g| g.group_name.clone());
    let default_layout = groups.first().and_then(|g| g.default_layout.clone());
    let default_im = groups.first().and_then(|g| g.default_im.clone());

    let mut configured_ims = Vec::new();
    for g in &groups {
        for item in &g.items {
            if !configured_ims.iter().any(|existing| existing == &item.name) {
                configured_ims.push(item.name.clone());
            }
        }
    }

    Fcitx5ProfileSummary {
        active_group,
        default_layout,
        default_im,
        configured_ims,
        groups,
    }
}

/// Resolve `$XDG_CONFIG_HOME`, `$HOME/.config`, trusted `getpwuid_r`, or UID-private `0700` dir.
fn resolve_xdg_config_root() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config")
}

/// Resolve `~/.config/fcitx5/profile` respecting `$XDG_CONFIG_HOME`.
pub fn default_fcitx5_profile_path() -> PathBuf {
    resolve_xdg_config_root().join("fcitx5/profile")
}

fn current_effective_uid() -> u32 {
    // SAFETY: `libc::geteuid()` is a thread-safe, infallible POSIX syscall returning the caller EUID.
    unsafe { libc::geteuid() }
}

fn read_proc_real_uid(proc_pid_dir: &Path) -> Option<u32> {
    let status = read_bounded_utf8(&proc_pid_dir.join("status"), 16 * 1024)?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

fn is_fcitx5_daemon_proc(proc_pid_dir: &Path) -> bool {
    if let Some(comm) = read_bounded_utf8(&proc_pid_dir.join("comm"), 256)
        && comm.trim() == "fcitx5"
    {
        return true;
    }
    if let Ok(bytes) = fs::read(proc_pid_dir.join("cmdline"))
        && let Some(first_nul) = bytes.split(|&b| b == 0).next()
        && let Ok(argv0) = std::str::from_utf8(first_nul)
    {
        let base = Path::new(argv0.trim())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        return base == "fcitx5";
    }
    false
}

/// Scan `proc_root` for a running `fcitx5` daemon PID owned by `target_uid` (if provided).
pub fn probe_fcitx5_pid_in(proc_root: &Path, target_uid: Option<u32>) -> Option<u32> {
    let entries = fs::read_dir(proc_root).ok()?;
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name_str.parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(uid) = target_uid
            && read_proc_real_uid(&path) != Some(uid)
        {
            continue;
        }
        if is_fcitx5_daemon_proc(&path) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids.into_iter().next()
}

/// Return the preferred installed Fcitx5 GUI configuration binary, if any.
pub fn resolve_fcitx5_configtool_binary() -> Option<&'static str> {
    ["fcitx5-configtool", "fcitx5-config-qt"]
        .into_iter()
        .find(|bin| command_in_path(bin))
}

fn non_empty_env_var(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Inspect Fcitx5 status inside explicit `config_root` and `proc_root` directories (unit-testable).
pub fn probe_fcitx5_diagnostics_in(
    config_root: &Path,
    proc_root: &Path,
    target_uid: Option<u32>,
) -> Fcitx5Diagnostics {
    let profile_path = config_root.join("fcitx5/profile");
    let raw_profile = read_bounded_utf8(&profile_path, MAX_TEXT_FILE_BYTES);
    let profile_exists = raw_profile.is_some();
    let profile = raw_profile
        .as_deref()
        .map(parse_fcitx5_profile)
        .unwrap_or_default();

    Fcitx5Diagnostics {
        binary_installed: command_in_path("fcitx5"),
        configtool_installed: resolve_fcitx5_configtool_binary().is_some(),
        running_pid: probe_fcitx5_pid_in(proc_root, target_uid),
        profile_path,
        profile_exists,
        profile,
        env_xmodifiers: non_empty_env_var("XMODIFIERS"),
        env_gtk_im_module: non_empty_env_var("GTK_IM_MODULE"),
        env_qt_im_module: non_empty_env_var("QT_IM_MODULE"),
    }
}

/// Probe live Fcitx5 installation, running PID, and `~/.config/fcitx5/profile` input methods.
pub fn probe_fcitx5_diagnostics() -> Fcitx5Diagnostics {
    probe_fcitx5_diagnostics_in(
        &resolve_xdg_config_root(),
        Path::new(PROC_ROOT_PATH),
        Some(current_effective_uid()),
    )
}

/// Spawn `fcitx5-configtool` (or `fcitx5-config-qt`) detached in its own session.
pub fn open_fcitx5_config() -> Result<(), SystemOpsError> {
    let Some(bin) = resolve_fcitx5_configtool_binary() else {
        return Err(SystemOpsError::CommandFailed(
            "fcitx5-configtool is not installed".into(),
        ));
    };
    let mut cmd = std::process::Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `pre_exec` runs in the forked child before `exec` and invokes only async-signal-safe `libc::setsid()`.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Safely restart or launch the user's `fcitx5` daemon and return its updated PID if running.
pub async fn restart_fcitx5() -> Result<Option<u32>, SystemOpsError> {
    if !command_in_path("fcitx5") {
        return Err(SystemOpsError::CommandFailed(
            "fcitx5 is not installed".into(),
        ));
    }

    // Honor systemd user supervision if active (some desktop setups run `fcitx5.service`).
    if command_in_path("systemctl") {
        let is_unit_active = tokio::time::timeout(
            SUBPROCESS_TIMEOUT,
            Command::new("systemctl")
                .args(["--user", "is-active", "--quiet", "fcitx5.service"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|st| st.success());

        if is_unit_active {
            let out = tokio::time::timeout(
                FCITX5_RESTART_TIMEOUT,
                Command::new("systemctl")
                    .args(["--user", "restart", "fcitx5.service"])
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .map_err(|_| SystemOpsError::CommandFailed("systemctl restart fcitx5 timed out".into()))??;
            if !out.status.success() {
                return Err(SystemOpsError::CommandFailed(
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            return Ok(probe_fcitx5_pid_in(
                Path::new(PROC_ROOT_PATH),
                Some(current_effective_uid()),
            ));
        }
    }

    let mut cmd = Command::new("fcitx5");
    cmd.args(["-d", "-r"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: `pre_exec` runs post-fork pre-exec and calls only async-signal-safe `libc::setsid()`.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    let output = tokio::time::timeout(FCITX5_RESTART_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("fcitx5 -d -r timed out".into()))??;
    if !output.status.success() {
        let err_msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if err_msg.is_empty() {
            format!("fcitx5 exited with status {}", output.status)
        } else {
            err_msg
        }));
    }

    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(probe_fcitx5_pid_in(
        Path::new(PROC_ROOT_PATH),
        Some(current_effective_uid()),
    ))
}

// ============================================================================
// 3. Extended Default App MIME Roles (Image / Video / Audio / PDF / Archive)
// ============================================================================

/// Extended media, document, and archive XDG MIME default application categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtendedMimeRole {
    ImageViewer,
    VideoPlayer,
    AudioPlayer,
    PdfViewer,
    ArchiveManager,
}

impl ExtendedMimeRole {
    pub const ALL: [Self; 5] = [
        Self::ImageViewer,
        Self::VideoPlayer,
        Self::AudioPlayer,
        Self::PdfViewer,
        Self::ArchiveManager,
    ];

    /// Primary MIME type used to query the current default handler via `xdg-mime query default`.
    pub const fn primary_mime(self) -> &'static str {
        self.mime_types()[0]
    }

    /// Full list of related MIME types assigned atomically when changing this role.
    pub const fn mime_types(self) -> &'static [&'static str] {
        match self {
            Self::ImageViewer => &["image/png", "image/jpeg", "image/webp", "image/gif"],
            Self::VideoPlayer => &["video/mp4", "video/x-matroska", "video/webm"],
            Self::AudioPlayer => &["audio/mpeg", "audio/flac", "audio/ogg", "audio/wav"],
            Self::PdfViewer => &["application/pdf"],
            Self::ArchiveManager => &[
                "application/zip",
                "application/x-tar",
                "application/x-7z-compressed",
                "application/gzip",
            ],
        }
    }

    /// Freedesktop `.desktop` `Categories=` tokens used as fallback when `MimeType=` is absent.
    pub const fn fallback_categories(self) -> &'static [&'static str] {
        match self {
            Self::ImageViewer => &["Viewer", "Photography", "RasterGraphics"],
            Self::VideoPlayer => &["Video"],
            Self::AudioPlayer => &["Audio", "Music"],
            Self::PdfViewer => &["Viewer", "DocumentViewer"],
            Self::ArchiveManager => &["Archiving", "Compression"],
        }
    }
}

/// Validate a `.desktop` entry ID before passing it to `xdg-mime default`.
pub fn validate_desktop_entry_id(desktop_id: &str) -> Result<String, SystemOpsError> {
    let trimmed = desktop_id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.len() > 255
        || !trimmed.ends_with(".desktop")
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid desktop entry ID: {trimmed}"
        )));
    }
    Ok(trimmed.to_string())
}

/// Build validated `xdg-mime` arguments (`["default", "<desktop_id>", "<mime1>", ...]`).
pub fn build_xdg_mime_set_args(
    role: ExtendedMimeRole,
    desktop_id: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let id = validate_desktop_entry_id(desktop_id)?;
    let mut args = Vec::with_capacity(2 + role.mime_types().len());
    args.push("default".to_string());
    args.push(id);
    for mime in role.mime_types() {
        args.push((*mime).to_string());
    }
    Ok(args)
}

/// Query current default `.desktop` IDs concurrently across all 5 [`ExtendedMimeRole`]s via `xdg-mime`.
pub async fn query_extended_default_apps() -> HashMap<ExtendedMimeRole, Option<String>> {
    let mut out = HashMap::new();
    if !command_in_path("xdg-mime") {
        for role in ExtendedMimeRole::ALL {
            out.insert(role, None);
        }
        return out;
    }

    let mut set = JoinSet::new();
    for role in ExtendedMimeRole::ALL {
        let primary_mime = role.primary_mime();
        set.spawn(async move {
            let val = tokio::time::timeout(
                SUBPROCESS_TIMEOUT,
                Command::new("xdg-mime")
                    .args(["query", "default", primary_mime])
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());
            (role, val)
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok((role, val)) = res {
            out.insert(role, val);
        }
    }
    out
}

/// Assign `desktop_id` (e.g. `"mpv.desktop"`) to every MIME type of `role` via `xdg-mime default`.
pub async fn set_extended_default_app(
    role: ExtendedMimeRole,
    desktop_id: &str,
) -> Result<(), SystemOpsError> {
    let args = build_xdg_mime_set_args(role, desktop_id)?;
    if !command_in_path("xdg-mime") {
        return Err(SystemOpsError::CommandFailed(
            "xdg-mime is not installed".into(),
        ));
    }
    let res = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new("xdg-mime")
            .args(&args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| SystemOpsError::CommandFailed("xdg-mime timed out".into()))??;
    if !res.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&res.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

/// Extract declared `MimeType=` entries from `[Desktop Entry]` text.
pub fn parse_desktop_mime_types(content: &str) -> Vec<String> {
    let mut in_desktop_entry = false;
    let mut mimes = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if in_desktop_entry {
                break;
            }
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "MimeType"
        {
            for m in v.split(';') {
                let mt = m.trim().to_ascii_lowercase();
                if !mt.is_empty() && !mimes.iter().any(|existing| existing == &mt) {
                    mimes.push(mt);
                }
            }
            break;
        }
    }
    mimes
}

/// Check whether a `.desktop` file supports `role` via declared `MimeType=` or Freedesktop `Categories=`.
pub fn desktop_entry_supports_extended_role(
    desktop_path: &Path,
    categories: &[String],
    role: ExtendedMimeRole,
) -> bool {
    if let Some(content) = read_bounded_utf8(desktop_path, MAX_TEXT_FILE_BYTES) {
        let mimes = parse_desktop_mime_types(&content);
        if role
            .mime_types()
            .iter()
            .any(|target| mimes.iter().any(|declared| declared == target))
        {
            return true;
        }
    }
    categories_match_extended_role(categories, role)
}

/// Fast category-only matcher usable synchronously before background `.desktop` MIME reads complete.
pub fn categories_match_extended_role(categories: &[String], role: ExtendedMimeRole) -> bool {
    let fallbacks = role.fallback_categories();
    categories.iter().any(|cat| {
        let c = cat.trim();
        fallbacks.iter().any(|fb| c.eq_ignore_ascii_case(fb))
    })
}

/// Filter `desktop_apps` into `(desktop_id, label)` candidates for `role` off the UI thread,
/// checking real `.desktop` `MimeType=` entries as well as Freedesktop `Categories=`.
pub fn collect_extended_role_candidate_ids(
    apps: &[(String, PathBuf, Vec<String>)],
    role: ExtendedMimeRole,
) -> Vec<String> {
    let mut matched = Vec::new();
    for (desktop_id, desktop_path, categories) in apps {
        if desktop_entry_supports_extended_role(desktop_path, categories, role)
            && !matched.iter().any(|id| id == desktop_id)
        {
            matched.push(desktop_id.clone());
            if matched.len() >= 16 {
                break;
            }
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "niridesk-input-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn parses_real_input_devices_and_filters_acpi_and_alsa_noise() {
        let fixture = r#"
I: Bus=0019 Vendor=0000 Product=0001 Version=0000
N: Name="Power Button"
P: Phys=LNXPWRBN/button/input0
S: Sysfs=/devices/platform/LNXPWRBN:00/input/input2
H: Handlers=kbd event2
B: PROP=0
B: EV=3
B: KEY=8000 10000000000000 0

I: Bus=0000 Vendor=0000 Product=0000 Version=0000
N: Name="HDA Intel PCH HDMI/DP,pcm=3"
P: Phys=ALSA
S: Sysfs=/devices/pci0000:00/sound/card1/input16
H: Handlers=event16
B: PROP=0
B: EV=21
B: SW=140

I: Bus=0003 Vendor=0416 Product=5021 Version=0110
N: Name="Maxsun USB_HID"
P: Phys=usb-0000:80:14.0-8/input0
S: Sysfs=/devices/pci0000:80/usb3/3-8/input/input9
H: Handlers=event9
B: PROP=0
B: EV=9

I: Bus=0003 Vendor=36f9 Product=d000 Version=0111
N: Name="C-Media Electronics Inc. XIBERIA S21 MAX"
P: Phys=usb-0000:80:14.0-9.3/input4
S: Sysfs=/devices/pci0000:80/usb3/3-9/input/input12
H: Handlers=kbd event12
B: PROP=0
B: EV=13
B: KEY=40 0 0 0 0 0 0 1000000000 c000000000000 0

I: Bus=0003 Vendor=2dc8 Product=5209 Version=0111
N: Name="8BitDo Retro 108 Keyboard"
P: Phys=usb-0000:80:14.0-5/input1
S: Sysfs=/devices/pci0000:80/usb3/3-5/input/input8
H: Handlers=sysrq kbd leds event8
B: PROP=0
B: EV=12001f
B: KEY=3f00733fff 0 0 483ffff17aff32d bfd4444600000000 1 130ff38b17d007 ffff7bfad941dfff ffbeffdfffefffff fffffffffffffffe

I: Bus=0003 Vendor=1532 Product=00c5 Version=0111
N: Name="Razer DeathAdder V3 HyperSpeed"
P: Phys=usb-0000:80:14.0-10.4/input0
S: Sysfs=/devices/pci0000:80/usb3/3-10/input/input33
H: Handlers=event3 mouse0
B: PROP=0
B: EV=17
B: KEY=3f0000 0 0 0 0
B: REL=903

I: Bus=0003 Vendor=1532 Product=00c5 Version=0111
N: Name="Razer DeathAdder V3 HyperSpeed Mouse"
P: Phys=usb-0000:80:14.0-10.4/input1
S: Sysfs=/devices/pci0000:80/usb3/3-10/input/input34
H: Handlers=event5 mouse2
B: PROP=0
B: EV=17
B: KEY=3f0000 0 0 0 0
B: REL=903

I: Bus=0018 Vendor=04f3 Product=3128 Version=0100
N: Name="ELAN071A:00 04F3:3128 Touchpad"
P: Phys=i2c-ELAN071A:00
S: Sysfs=/devices/platform/AMDI0010:01/i2c-1/input/input14
H: Handlers=mouse1 event14
B: PROP=5
B: EV=1b
B: KEY=e520 10000 0 0 0 0

I: Bus=0011 Vendor=0001 Product=0001 Version=ab41
N: Name="AT Translated Set 2 keyboard"
P: Phys=isa0060/serio0/input0
S: Sysfs=/devices/platform/i8042/serio0/input/input4
H: Handlers=sysrq kbd event4 leds
B: PROP=0
B: EV=120013
B: KEY=402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe

I: Bus=0005 Vendor=054c Product=0ce6 Version=0100
N: Name="Wireless Controller"
P: Phys=6c:2f:80:90:a3:7a
S: Sysfs=/devices/pci0000:00/bluetooth/hci0/input20
H: Handlers=event20 js0
B: PROP=0
B: EV=20001b
B: KEY=7cdb000000000000 0 0 0 0

I: Bus=0003 Vendor=056a Product=0374 Version=0108
N: Name="Wacom Intuos S Pen"
P: Phys=usb-0000:00:14.0-2/input0
S: Sysfs=/devices/pci0000:00/usb1/input/input22
H: Handlers=mouse3 event22
B: PROP=0
B: EV=1b
B: KEY=1c01 0 0 0 0 0

I: Bus=0006 Vendor=0000 Product=0000 Version=0000
N: Name="ydotool virtual device"
P: Phys=
S: Sysfs=/devices/virtual/input/input99
H: Handlers=sysrq kbd event99
B: PROP=0
B: EV=120013
B: KEY=fffffffffffffffe
"#;

        let parsed = parse_proc_bus_input_devices(fixture);
        assert_eq!(parsed.len(), 7, "expected 6 physical + 1 virtual device, got {parsed:?}");

        let kb_usb = parsed.iter().find(|d| d.event_handler == "event8").unwrap();
        assert_eq!(kb_usb.category, InputDeviceCategory::Keyboard);
        assert_eq!(kb_usb.bus, InputBusType::Usb);
        assert_eq!(kb_usb.vid_pid(), "2dc8:5209");
        assert!(!kb_usb.is_virtual);

        let kb_ps2 = parsed.iter().find(|d| d.event_handler == "event4").unwrap();
        assert_eq!(kb_ps2.category, InputDeviceCategory::Keyboard);
        assert_eq!(kb_ps2.bus, InputBusType::Ps2);

        let mouse = parsed.iter().find(|d| d.vid_pid() == "1532:00c5").unwrap();
        assert_eq!(mouse.category, InputDeviceCategory::Mouse);
        assert_eq!(mouse.bus, InputBusType::Usb);
        assert_eq!(mouse.dev_node(), "/dev/input/event3");

        let touchpad = parsed.iter().find(|d| d.event_handler == "event14").unwrap();
        assert_eq!(touchpad.category, InputDeviceCategory::Touchpad);
        assert_eq!(touchpad.bus, InputBusType::I2c);
        assert_eq!(touchpad.vid_pid(), "04f3:3128");

        let gamepad = parsed.iter().find(|d| d.event_handler == "event20").unwrap();
        assert_eq!(gamepad.category, InputDeviceCategory::Gamepad);
        assert_eq!(gamepad.bus, InputBusType::Bluetooth);
        assert_eq!(gamepad.vid_pid(), "054c:0ce6");

        let tablet = parsed.iter().find(|d| d.event_handler == "event22").unwrap();
        assert_eq!(tablet.category, InputDeviceCategory::Tablet);
        assert_eq!(tablet.vid_pid(), "056a:0374");

        let virt = parsed.iter().find(|d| d.event_handler == "event99").unwrap();
        assert_eq!(virt.category, InputDeviceCategory::Keyboard);
        assert_eq!(virt.bus, InputBusType::Virtual);
        assert!(virt.is_virtual);
    }

    #[test]
    fn probes_proc_input_fixture_file_and_handles_missing_gracefully() {
        let dir = make_temp_dir("proc-input");
        let missing = dir.join("missing");
        assert!(probe_input_devices_from(&missing).is_empty());

        let file = dir.join("devices");
        fs::write(
            &file,
            "I: Bus=0003 Vendor=046d Product=c077 Version=0111\nN: Name=\"Logitech Mouse\"\nP: Phys=usb-1/input0\nH: Handlers=mouse0 event1\nB: EV=17\nB: KEY=70000 0 0 0 0\nB: REL=903\n",
        )
        .unwrap();
        let list = probe_input_devices_from(&file);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].category, InputDeviceCategory::Mouse);
        assert_eq!(list[0].vid_pid(), "046d:c077");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_fcitx5_profile_and_probes_mock_proc_diagnostics() {
        let profile_raw = r#"
[Groups/0]
# Group Name
Name=默认
# Layout
Default Layout=us
# Default Input Method
DefaultIM=rime

[Groups/0/Items/0]
Name=keyboard-us
# Layout=

[Groups/0/Items/1]
Name=rime
Layout=us

[Groups/1]
Name=日本語
Default Layout=jp
DefaultIM=mozc

[Groups/1/Items/0]
Name=mozc

[GroupOrder]
0=默认
1=日本語
"#;
        let parsed = parse_fcitx5_profile(profile_raw);
        assert_eq!(parsed.active_group.as_deref(), Some("默认"));
        assert_eq!(parsed.default_layout.as_deref(), Some("us"));
        assert_eq!(parsed.default_im.as_deref(), Some("rime"));
        assert_eq!(parsed.configured_ims, vec!["keyboard-us", "rime", "mozc"]);
        assert_eq!(parsed.groups.len(), 2);
        assert_eq!(parsed.groups[0].items[1].layout.as_deref(), Some("us"));

        let dir = make_temp_dir("fcitx5-diag");
        let cfg_root = dir.join("config");
        let proc_root = dir.join("proc");
        fs::create_dir_all(cfg_root.join("fcitx5")).unwrap();
        fs::write(cfg_root.join("fcitx5/profile"), profile_raw).unwrap();

        // Non-matching process (`fcitx5-configtool`) + matching user daemon (`fcitx5`)
        fs::create_dir_all(proc_root.join("120")).unwrap();
        fs::write(proc_root.join("120/comm"), "fcitx5-configto\n").unwrap();
        fs::write(proc_root.join("120/cmdline"), b"/usr/bin/fcitx5-configtool\0").unwrap();
        fs::write(proc_root.join("120/status"), "Name:\tfcitx5-configto\nUid:\t1000\t1000\t1000\t1000\n").unwrap();

        fs::create_dir_all(proc_root.join("456")).unwrap();
        fs::write(proc_root.join("456/comm"), "fcitx5\n").unwrap();
        fs::write(proc_root.join("456/cmdline"), b"/usr/bin/fcitx5\0-d\0").unwrap();
        fs::write(proc_root.join("456/status"), "Name:\tfcitx5\nUid:\t1000\t1000\t1000\t1000\n").unwrap();

        let diag = probe_fcitx5_diagnostics_in(&cfg_root, &proc_root, Some(1000));
        assert!(diag.profile_exists);
        assert_eq!(diag.running_pid, Some(456));
        assert_eq!(diag.profile.configured_ims, vec!["keyboard-us", "rime", "mozc"]);

        // Missing profile & wrong UID degrades gracefully
        let empty_cfg = dir.join("missing-cfg");
        let diag_missing = probe_fcitx5_diagnostics_in(&empty_cfg, &proc_root, Some(2000));
        assert!(!diag_missing.profile_exists);
        assert_eq!(diag_missing.running_pid, None);
        assert!(diag_missing.profile.configured_ims.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extended_mime_roles_validate_args_and_match_desktop_files() {
        assert_eq!(ExtendedMimeRole::ImageViewer.primary_mime(), "image/png");
        assert_eq!(ExtendedMimeRole::VideoPlayer.primary_mime(), "video/mp4");
        assert_eq!(ExtendedMimeRole::AudioPlayer.primary_mime(), "audio/mpeg");
        assert_eq!(ExtendedMimeRole::PdfViewer.primary_mime(), "application/pdf");
        assert_eq!(
            ExtendedMimeRole::ArchiveManager.primary_mime(),
            "application/zip"
        );

        let args = build_xdg_mime_set_args(ExtendedMimeRole::PdfViewer, "org.pwmt.zathura.desktop")
            .expect("valid desktop id");
        assert_eq!(
            args,
            vec!["default", "org.pwmt.zathura.desktop", "application/pdf"]
        );

        for bad in ["", "firefox", "../evil.desktop", "a/b.desktop", "bad\nid.desktop"] {
            assert!(
                validate_desktop_entry_id(bad).is_err(),
                "expected invalid desktop ID rejection for {bad:?}"
            );
        }

        let dir = make_temp_dir("mime-desktop");
        let chrome_desktop = dir.join("com.google.Chrome.desktop");
        fs::write(
            &chrome_desktop,
            "[Desktop Entry]\nType=Application\nName=Google Chrome\nCategories=Network;WebBrowser;\nMimeType=text/html;application/pdf;\n\n[Desktop Action new-window]\nMimeType=image/png;\n",
        )
        .unwrap();

        assert!(desktop_entry_supports_extended_role(
            &chrome_desktop,
            &["Network".into(), "WebBrowser".into()],
            ExtendedMimeRole::PdfViewer
        ));
        // Must ignore `[Desktop Action ...]` MimeType so Chrome isn't falsely treated as ImageViewer!
        assert!(!desktop_entry_supports_extended_role(
            &chrome_desktop,
            &["Network".into(), "WebBrowser".into()],
            ExtendedMimeRole::ImageViewer
        ));

        let ark_desktop = dir.join("org.kde.ark.desktop");
        fs::write(
            &ark_desktop,
            "[Desktop Entry]\nType=Application\nName=Ark\nCategories=Qt;KDE;Utility;Archiving;\n",
        )
        .unwrap();
        assert!(desktop_entry_supports_extended_role(
            &ark_desktop,
            &["Qt".into(), "KDE".into(), "Utility".into(), "Archiving".into()],
            ExtendedMimeRole::ArchiveManager
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
