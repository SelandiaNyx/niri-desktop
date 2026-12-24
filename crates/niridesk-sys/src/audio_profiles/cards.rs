//! Audio card bus/codec classification, identifier validation, and native `libpulse` card
//! enumeration / profile switching.
//!
//! Does NOT own PipeWire echo-cancel drop-in management ([`super::echo_cancel`]).

use std::env;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::audio::AudioError;

const PACTL_QUERY_TIMEOUT_SECS: u64 = 4;
const PACTL_SET_TIMEOUT_SECS: u64 = 5;

/// Hardware transport / bus classification for a PipeWire/PulseAudio card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioCardBus {
    Bluetooth,
    Usb,
    Pci,
    HdmiDisplayPort,
    Other,
}

impl AudioCardBus {
    /// Localized display label obeying strict single-language copy rules.
    pub const fn label(self, is_zh: bool) -> &'static str {
        match (self, is_zh) {
            (Self::Bluetooth, true) => "Bluetooth 蓝牙",
            (Self::Bluetooth, false) => "Bluetooth",
            (Self::Usb, true) => "USB",
            (Self::Usb, false) => "USB",
            (Self::Pci, true) => "PCIe 主板",
            (Self::Pci, false) => "PCIe / Onboard",
            (Self::HdmiDisplayPort, true) => "HDMI/DP",
            (Self::HdmiDisplayPort, false) => "HDMI / DP",
            (Self::Other, true) => "其他设备",
            (Self::Other, false) => "Other",
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Bluetooth => "bluetooth-active-symbolic",
            Self::Usb => "audio-headphones-symbolic",
            Self::Pci => "audio-card-symbolic",
            Self::HdmiDisplayPort => "video-display-symbolic",
            Self::Other => "audio-speakers-symbolic",
        }
    }
}

/// Recognized Bluetooth audio codec / profile mode parsed from `bluez_card.*` profile names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BluetoothCodecKind {
    Ldac,
    AptxHd,
    Aptx,
    Aac,
    SbcXq,
    Sbc,
    HeadsetUnit,
    Other,
}

impl BluetoothCodecKind {
    /// Parse a PipeWire BlueZ card profile identifier into a [`BluetoothCodecKind`].
    pub fn from_profile_name(profile_name: &str) -> Option<Self> {
        let low = profile_name.trim().to_ascii_lowercase();
        if low.is_empty() || low == "off" {
            return None;
        }
        if low.contains("headset-head-unit")
            || low.contains("handsfree_head_unit")
            || low.contains("handsfree-head-unit")
        {
            return Some(Self::HeadsetUnit);
        }
        if low.starts_with("a2dp") || low.starts_with("bap") {
            if low.contains("ldac") {
                Some(Self::Ldac)
            } else if low.contains("aptx_hd") || low.contains("aptx-hd") {
                Some(Self::AptxHd)
            } else if low.contains("aptx") {
                Some(Self::Aptx)
            } else if low.contains("aac") {
                Some(Self::Aac)
            } else if low.contains("sbc_xq") || low.contains("sbc-xq") {
                Some(Self::SbcXq)
            } else if low == "a2dp-sink" || low == "a2dp_sink" || low.contains("sbc") {
                Some(Self::Sbc)
            } else {
                Some(Self::Other)
            }
        } else {
            None
        }
    }

    /// Short uppercase codec badge label safe for both `zh_CN` and `en_US`.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Ldac => "LDAC",
            Self::AptxHd => "aptX HD",
            Self::Aptx => "aptX",
            Self::Aac => "AAC",
            Self::SbcXq => "SBC-XQ",
            Self::Sbc => "SBC",
            Self::HeadsetUnit => "HFP",
            Self::Other => "A2DP",
        }
    }

    pub const fn is_a2dp_playback(self) -> bool {
        !matches!(self, Self::HeadsetUnit)
    }
}

/// One selectable profile on a PipeWire/PulseAudio audio card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioCardProfileInfo {
    pub name: String,
    pub description: String,
    pub sinks: u32,
    pub sources: u32,
    pub priority: u32,
    pub available: bool,
    pub active: bool,
    pub bluetooth_codec: Option<BluetoothCodecKind>,
}

/// Discovered PipeWire/PulseAudio card and its full profile inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioCardInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub driver: String,
    pub bus: AudioCardBus,
    pub bus_raw: Option<String>,
    pub icon_name: Option<String>,
    pub active_profile: Option<String>,
    pub bluetooth_address: Option<String>,
    pub profiles: Vec<AudioCardProfileInfo>,
}

impl AudioCardInfo {
    pub fn active_profile_info(&self) -> Option<&AudioCardProfileInfo> {
        let active = self.active_profile.as_deref()?;
        self.profiles.iter().find(|p| p.name == active)
    }

    pub fn is_bluetooth(&self) -> bool {
        self.bus == AudioCardBus::Bluetooth
    }
}

/// Complete read-only card-list probe result with explicit daemon/CLI availability state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioCardsProbe {
    pub pactl_available: bool,
    pub pipewire_online: bool,
    pub cards: Vec<AudioCardInfo>,
    pub error: Option<String>,
}

/// Validate a PipeWire/PulseAudio card name (`alsa_card.*`, `bluez_card.*`, etc.).
///
/// Rejects empty strings, leading `-` (CLI flag injection), whitespace, NUL/control bytes,
/// path separators, and shell metacharacters.
pub fn validate_card_name(name: &str) -> Result<&str, AudioError> {
    validate_pactl_identifier(name, "card name")
}

/// Validate a PipeWire/PulseAudio card profile token (`a2dp-sink-ldac`, `output:hdmi-stereo`, etc.).
pub fn validate_profile_name(name: &str) -> Result<&str, AudioError> {
    validate_pactl_identifier(name, "profile name")
}

fn validate_pactl_identifier<'a>(raw: &'a str, field: &str) -> Result<&'a str, AudioError> {
    if raw.is_empty() || raw != raw.trim() {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: empty or untrimmed identifier"
        )));
    }
    if raw.len() > 256 {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: exceeds 256 bytes"
        )));
    }
    if raw.starts_with('-') {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: cannot start with '-'"
        )));
    }
    if !raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '+' | '-'))
    {
        return Err(AudioError::CommandFailed(format!(
            "invalid {field}: contains disallowed characters"
        )));
    }
    Ok(raw)
}

/// Construct validated arguments for `pactl set-card-profile <card> <profile>`.
pub fn build_set_card_profile_args(
    card_name: &str,
    profile_name: &str,
) -> Result<[String; 3], AudioError> {
    let card = validate_card_name(card_name)?;
    let profile = validate_profile_name(profile_name)?;
    Ok([
        "set-card-profile".to_string(),
        card.to_string(),
        profile.to_string(),
    ])
}

fn parse_bool_or_availability(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_u64().is_some_and(|v| v != 0),
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "available" | "1"
        ),
        _ => true,
    }
}

fn json_u32(val: Option<&Value>) -> u32 {
    match val {
        Some(Value::Number(n)) => n.as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u32>().unwrap_or(0),
        _ => 0,
    }
}

fn classify_card_bus(
    card_name: &str,
    driver: &str,
    props: Option<&serde_json::Map<String, Value>>,
    profiles: &[AudioCardProfileInfo],
) -> (AudioCardBus, Option<String>) {
    let bus_raw = props
        .and_then(|p| p.get("device.bus"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let dev_api = props
        .and_then(|p| p.get("device.api"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let driver_low = driver.to_ascii_lowercase();
    let name_low = card_name.to_ascii_lowercase();
    let bus_low = bus_raw.as_deref().unwrap_or("").to_ascii_lowercase();

    if driver_low.contains("bluez")
        || dev_api.contains("bluez")
        || bus_low == "bluetooth"
        || name_low.starts_with("bluez_card.")
    {
        return (AudioCardBus::Bluetooth, bus_raw);
    }

    if bus_low == "usb" || name_low.starts_with("alsa_card.usb-") {
        return (AudioCardBus::Usb, bus_raw);
    }

    let has_hdmi_profile = profiles
        .iter()
        .any(|p| p.name.to_ascii_lowercase().contains("hdmi"));
    let has_analog_profile = profiles
        .iter()
        .any(|p| p.name.to_ascii_lowercase().contains("analog"));
    let mixer_is_hdmi = props
        .and_then(|p| p.get("alsa.mixer_name"))
        .and_then(Value::as_str)
        .is_some_and(|m| m.to_ascii_lowercase().contains("hdmi"));

    if (bus_low == "pci" || name_low.starts_with("alsa_card.pci-"))
        && ((has_hdmi_profile && !has_analog_profile) || (mixer_is_hdmi && !has_analog_profile))
    {
        return (AudioCardBus::HdmiDisplayPort, bus_raw);
    }

    if bus_low == "pci" || name_low.starts_with("alsa_card.pci-") {
        return (AudioCardBus::Pci, bus_raw);
    }

    if has_hdmi_profile && !has_analog_profile {
        return (AudioCardBus::HdmiDisplayPort, bus_raw);
    }

    (AudioCardBus::Other, bus_raw)
}

/// Parse `pactl -f json list cards` JSON output into structured [`AudioCardInfo`] records.
pub fn parse_pactl_cards_json(raw_json: &str) -> Result<Vec<AudioCardInfo>, AudioError> {
    let val: Value = serde_json::from_str(raw_json)?;
    let Some(arr) = val.as_array() else {
        return Err(AudioError::CommandFailed(
            "pactl cards JSON root is not an array".to_string(),
        ));
    };

    let mut cards = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            continue;
        };

        let index = json_u32(item.get("index"));
        let driver = item
            .get("driver")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("pipewire")
            .to_string();
        let props = item.get("properties").and_then(Value::as_object);

        let description = props
            .and_then(|p| {
                p.get("device.description")
                    .or_else(|| p.get("device.product.name"))
                    .or_else(|| p.get("device.nick"))
                    .or_else(|| p.get("alsa.card_name"))
            })
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();

        let icon_name = props
            .and_then(|p| p.get("device.icon_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let bluetooth_address = props
            .and_then(|p| p.get("api.bluez5.address").or_else(|| p.get("device.string")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.contains(':') && s.len() >= 11)
            .map(ToOwned::to_owned);

        let active_profile = item
            .get("active_profile")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let mut profiles = Vec::new();
        if let Some(prof_map) = item.get("profiles").and_then(Value::as_object) {
            for (prof_name, prof_val) in prof_map {
                let p_name = prof_name.trim();
                if p_name.is_empty() {
                    continue;
                }
                let p_desc = prof_val
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(p_name)
                    .to_string();
                let sinks = json_u32(prof_val.get("sinks"));
                let sources = json_u32(prof_val.get("sources"));
                let priority = json_u32(prof_val.get("priority"));
                let available = parse_bool_or_availability(prof_val.get("available"));
                let active = active_profile.as_deref() == Some(p_name);
                let bluetooth_codec = BluetoothCodecKind::from_profile_name(p_name);

                profiles.push(AudioCardProfileInfo {
                    name: p_name.to_string(),
                    description: p_desc,
                    sinks,
                    sources,
                    priority,
                    available,
                    active,
                    bluetooth_codec,
                });
            }
        }

        // Deterministic sort: available first, `"off"` last, higher priority first, then name.
        profiles.sort_by(|a, b| {
            let a_off = a.name == "off";
            let b_off = b.name == "off";
            b.available
                .cmp(&a.available)
                .then_with(|| a_off.cmp(&b_off))
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| a.name.cmp(&b.name))
        });

        let (bus, bus_raw) = classify_card_bus(&name, &driver, props, &profiles);

        cards.push(AudioCardInfo {
            index,
            name,
            description,
            driver,
            bus,
            bus_raw,
            icon_name,
            active_profile,
            bluetooth_address,
            profiles,
        });
    }

    // Put Bluetooth and USB external audio cards ahead of internal PCI/HDMI cards, then by index.
    cards.sort_by(|a, b| {
        fn bus_rank(bus: AudioCardBus) -> u8 {
            match bus {
                AudioCardBus::Bluetooth => 0,
                AudioCardBus::Usb => 1,
                AudioCardBus::Pci => 2,
                AudioCardBus::HdmiDisplayPort => 3,
                AudioCardBus::Other => 4,
            }
        }
        bus_rank(a.bus)
            .cmp(&bus_rank(b.bus))
            .then_with(|| a.index.cmp(&b.index))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(cards)
}

pub(super) fn command_exists_in_path(bin: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let pv = path_var?;
    for dir in env::split_paths(pv) {
        let candidate = dir.join(bin);
        if candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        {
            return Some(candidate);
        }
    }
    None
}

/// Probe PipeWire/PulseAudio audio cards directly via native `libpulse` FFI (zero `pactl` spawns),
/// degrading cleanly when the audio daemon is offline.
pub async fn probe_audio_cards_status() -> AudioCardsProbe {
    let res = tokio::time::timeout(
        Duration::from_secs(PACTL_QUERY_TIMEOUT_SECS),
        tokio::task::spawn_blocking(crate::audio::pulse_ops::list_audio_cards),
    )
    .await;

    match res {
        Ok(Ok(Ok(cards))) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: true,
            cards,
            error: None,
        },
        Ok(Ok(Err(err))) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some(err.to_string()),
        },
        Ok(Err(err)) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some(err.to_string()),
        },
        Err(_) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some("libpulse card probe timed out".to_string()),
        },
    }
}

/// Convenience wrapper returning only discovered audio cards (`Vec::new()` when offline).
pub async fn probe_audio_cards() -> Vec<AudioCardInfo> {
    probe_audio_cards_status().await.cards
}

/// Switch a PipeWire/PulseAudio card's active profile directly via native `libpulse` FFI
/// after validating both identifiers against malformed characters.
pub async fn set_card_profile(card_name: &str, profile_name: &str) -> Result<(), AudioError> {
    let _ = build_set_card_profile_args(card_name, profile_name)?;
    let card_owned = card_name.to_string();
    let prof_owned = profile_name.to_string();
    tokio::time::timeout(
        Duration::from_secs(PACTL_SET_TIMEOUT_SECS),
        tokio::task::spawn_blocking(move || {
            crate::audio::pulse_ops::set_card_profile(&card_owned, &prof_owned)
        }),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("libpulse set-card-profile timed out".to_string()))?
    .map_err(|e| AudioError::CommandFailed(e.to_string()))?
}
