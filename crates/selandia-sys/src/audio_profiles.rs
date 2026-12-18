//! PipeWire / PulseAudio Audio Card Profile Switcher, Bluetooth Codec Engine &
//! Built-in WebRTC Echo-Cancel / Noise Suppression Drop-in Guard.
//!
//! - **What this file owns**:
//!   1. **Audio Card Profile & Bluetooth Codec Inspector/Switcher**:
//!      Queries `pactl -f json list cards` with bounded timeout and graceful degradation when
//!      `pactl` is absent or PipeWire is offline, classifying PCIe/USB/HDMI-DP/Bluetooth cards,
//!      active/available profiles, and Bluetooth codecs (`LDAC`, `aptX HD`, `aptX`, `AAC`,
//!      `SBC-XQ`, `SBC`, `HFP/HSP`), plus validated `set_card_profile(card, profile)`.
//!   2. **PipeWire Built-in Echo-Cancel / Noise Suppression Guard**:
//!      Manages an isolated user-level drop-in at
//!      `$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf` configuring
//!      PipeWire's native `libpipewire-module-echo-cancel` (`library.name = aec/libspa-aec-webrtc`,
//!      `flags = [ ifexists nofail ]`, WebRTC NS/AGC/HPF/VAD & `monitor.mode`), with atomic
//!      write/remove, graceful `systemctl --user try-restart pipewire.service`, and read-only
//!      `EasyEffects` installation/process detection.
//! - **Does NOT own**: PipeWire sink/source/stream volume mixing or quantum control (`audio.rs`),
//!   nor WirePlumber USB high-sample-rate & Wine buffer floor guards (`audio_guard.rs`).
//! - **Rule 1 & Fault-Isolation Boundaries**: Never hardcodes card names, ALSA indices, PCI BDFs,
//!   Bluetooth MACs, or `/home/<user>` paths; never crashes if `pactl`, `libpipewire-module-echo-cancel.so`,
//!   `libspa-aec-webrtc.so`, or `systemd --user` is unavailable.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::audio::AudioError;

/// Relative path under `$XDG_CONFIG_HOME` for the isolated PipeWire echo-cancel drop-in.
pub const PIPEWIRE_ECHO_CANCEL_REL: &str = "pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf";

/// Deterministic PipeWire virtual node names exposed by `52-selandia-echo-cancel.conf`.
pub const SELANDIA_ECHO_CANCEL_SOURCE_NAME: &str = "selandia_echo_cancel_source";
pub const SELANDIA_ECHO_CANCEL_SINK_NAME: &str = "selandia_echo_cancel_sink";

const PACTL_QUERY_TIMEOUT_SECS: u64 = 4;
const PACTL_SET_TIMEOUT_SECS: u64 = 5;
const SYSTEMCTL_TIMEOUT_SECS: u64 = 8;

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
            Self::AptxHd => "aptX",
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

fn command_exists_in_path(bin: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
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

/// Probe PipeWire/PulseAudio audio cards via bounded `pactl -f json list cards`, degrading cleanly
/// when `pactl` is missing or the audio daemon is offline.
pub async fn probe_audio_cards_status() -> AudioCardsProbe {
    let pactl_available = command_exists_in_path("pactl", env::var_os("PATH").as_deref()).is_some();
    if !pactl_available {
        return AudioCardsProbe {
            pactl_available: false,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some("pactl not installed".to_string()),
        };
    }

    let output_res = tokio::time::timeout(
        Duration::from_secs(PACTL_QUERY_TIMEOUT_SECS),
        Command::new("pactl")
            .args(["-f", "json", "list", "cards"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
    .await;

    let output = match output_res {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return AudioCardsProbe {
                pactl_available: true,
                pipewire_online: false,
                cards: Vec::new(),
                error: Some(err.to_string()),
            };
        }
        Err(_) => {
            return AudioCardsProbe {
                pactl_available: true,
                pipewire_online: false,
                cards: Vec::new(),
                error: Some("pactl list cards timed out".to_string()),
            };
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return AudioCardsProbe {
            pactl_available: true,
            pipewire_online: false,
            cards: Vec::new(),
            error: Some(if stderr.is_empty() {
                format!("pactl exited with {}", output.status)
            } else {
                stderr
            }),
        };
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    match parse_pactl_cards_json(&raw) {
        Ok(cards) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: true,
            cards,
            error: None,
        },
        Err(err) => AudioCardsProbe {
            pactl_available: true,
            pipewire_online: true,
            cards: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

/// Convenience wrapper returning only discovered audio cards (`Vec::new()` on offline/missing `pactl`).
pub async fn probe_audio_cards() -> Vec<AudioCardInfo> {
    probe_audio_cards_status().await.cards
}

/// Switch a PipeWire/PulseAudio card's active profile (`pactl set-card-profile <card> <profile>`)
/// after validating both identifiers against CLI injection and malformed characters.
pub async fn set_card_profile(card_name: &str, profile_name: &str) -> Result<(), AudioError> {
    let args = build_set_card_profile_args(card_name, profile_name)?;
    let arg_refs: [&str; 3] = [&args[0], &args[1], &args[2]];

    let output = tokio::time::timeout(
        Duration::from_secs(PACTL_SET_TIMEOUT_SECS),
        Command::new("pactl")
            .args(arg_refs)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("pactl set-card-profile timed out".to_string()))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AudioError::CommandFailed(if stderr.is_empty() {
            format!("pactl set-card-profile failed ({})", output.status)
        } else {
            stderr
        }));
    }
    Ok(())
}

// ============================================================================
// PipeWire Built-in Echo-Cancel / Noise Suppression Drop-in Guard
// ============================================================================

/// Options persisted inside `~/.config/pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoCancelOptions {
    pub noise_suppression: bool,
    pub gain_control: bool,
    pub high_pass_filter: bool,
    pub voice_detection: bool,
    pub monitor_mode: bool,
}

impl Default for EchoCancelOptions {
    fn default() -> Self {
        Self {
            noise_suppression: true,
            gain_control: true,
            high_pass_filter: true,
            voice_detection: true,
            monitor_mode: true,
        }
    }
}

/// Read-only detection result for third-party `EasyEffects` (never spawns or modifies it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EasyEffectsStatus {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub flatpak_installed: bool,
    pub running: bool,
}

/// Complete read-only snapshot of PipeWire built-in echo cancellation & noise suppression state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoCancelStatus {
    pub conf_installed: bool,
    pub conf_path: PathBuf,
    pub module_available: bool,
    pub webrtc_aec_available: bool,
    pub runtime_node_active: bool,
    pub options: EchoCancelOptions,
    pub easyeffects: EasyEffectsStatus,
}

impl EchoCancelStatus {
    pub fn is_supported(&self) -> bool {
        self.module_available && self.webrtc_aec_available
    }
}

/// Outcome returned after enabling, updating, or disabling `52-selandia-echo-cancel.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoCancelApplyOutcome {
    pub enabled: bool,
    pub conf_path: PathBuf,
    pub conf_written: bool,
    pub service_restarted: bool,
    pub restart_notice: Option<String>,
}

fn xdg_config_home() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(dir)
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join(".config")
    } else {
        PathBuf::from("/tmp/.config")
    }
}

/// Return the default user drop-in path (`$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/52-selandia-echo-cancel.conf`).
pub fn default_echo_cancel_conf_path() -> PathBuf {
    xdg_config_home().join(PIPEWIRE_ECHO_CANCEL_REL)
}

/// Detect whether PipeWire's `libpipewire-module-echo-cancel.so` and `libspa-aec-webrtc.so`
/// exist on this `x86_64` Arch Linux (or multi-arch) host.
pub fn detect_pipewire_echo_cancel_modules() -> (bool, bool) {
    let pw_dirs = [
        Path::new("/usr/lib/pipewire-0.3"),
        Path::new("/usr/lib64/pipewire-0.3"),
        Path::new("/usr/local/lib/pipewire-0.3"),
        Path::new("/usr/lib/x86_64-linux-gnu/pipewire-0.3"),
    ];
    let aec_dirs = [
        Path::new("/usr/lib/spa-0.2/aec"),
        Path::new("/usr/lib64/spa-0.2/aec"),
        Path::new("/usr/local/lib/spa-0.2/aec"),
        Path::new("/usr/lib/x86_64-linux-gnu/spa-0.2/aec"),
    ];
    detect_pipewire_echo_cancel_modules_in(&pw_dirs, &aec_dirs)
}

/// Pure testable helper for detecting PipeWire echo-cancel and WebRTC SPA AEC shared libraries.
pub fn detect_pipewire_echo_cancel_modules_in(
    module_dirs: &[&Path],
    spa_aec_dirs: &[&Path],
) -> (bool, bool) {
    let mod_ok = module_dirs
        .iter()
        .any(|d| d.join("libpipewire-module-echo-cancel.so").is_file());
    let aec_ok = spa_aec_dirs
        .iter()
        .any(|d| d.join("libspa-aec-webrtc.so").is_file());
    (mod_ok, aec_ok)
}

/// Read-only detection of `EasyEffects` binary, Flatpak export, and live process status.
pub fn detect_easyeffects_status() -> EasyEffectsStatus {
    let path_var = env::var_os("PATH");
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        });
    let user_flatpak = data_home.map(|d| d.join("flatpak/exports/bin"));
    let sys_flatpak = Path::new("/var/lib/flatpak/exports/bin");
    let mut flatpak_dirs: Vec<&Path> = vec![sys_flatpak];
    if let Some(ref u) = user_flatpak {
        flatpak_dirs.push(u.as_path());
    }
    detect_easyeffects_status_in(path_var.as_deref(), &flatpak_dirs, Path::new("/proc"))
}

/// Pure testable read-only detector for `EasyEffects` installation & process presence.
pub fn detect_easyeffects_status_in(
    path_var: Option<&OsStr>,
    flatpak_bin_dirs: &[&Path],
    proc_root: &Path,
) -> EasyEffectsStatus {
    let binary_path = command_exists_in_path("easyeffects", path_var);
    let flatpak_installed = flatpak_bin_dirs
        .iter()
        .any(|dir| dir.join("com.github.wwmm.easyeffects").is_file());
    let installed = binary_path.is_some() || flatpak_installed;

    let mut running = false;
    if let Ok(entries) = fs::read_dir(proc_root) {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            if !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let comm_path = entry.path().join("comm");
            if let Ok(comm) = fs::read_to_string(comm_path)
                && comm.trim().eq_ignore_ascii_case("easyeffects")
            {
                running = true;
                break;
            }
        }
    }

    EasyEffectsStatus {
        installed,
        binary_path,
        flatpak_installed,
        running,
    }
}

/// Render an isolated PipeWire SPA-JSON drop-in configuring `libpipewire-module-echo-cancel`
/// with PipeWire's built-in `aec/libspa-aec-webrtc` plugin and `flags = [ ifexists nofail ]`.
///
/// NOTE: PipeWire >= 1.2 replaced legacy `aec.method = webrtc` with `library.name = aec/libspa-aec-webrtc`
/// (emitting a deprecation warning if `aec.method` is passed). Using `flags = [ ifexists nofail ]`
/// prevents PipeWire startup failure if optional AEC plugins are absent on minimal hosts.
pub fn render_echo_cancel_conf(opts: &EchoCancelOptions) -> String {
    format!(
        "# Managed by Selandia Studio — PipeWire Built-in Echo Cancellation & Noise Suppression\n\
         # Zero third-party daemon dependency: uses PipeWire libpipewire-module-echo-cancel + WebRTC AEC.\n\
         context.modules = [\n\
           {{\n\
             name = libpipewire-module-echo-cancel\n\
             flags = [ ifexists nofail ]\n\
             args = {{\n\
               library.name = aec/libspa-aec-webrtc\n\
               monitor.mode = {monitor_mode}\n\
               aec.args = {{\n\
                 webrtc.noise_suppression = {noise_suppression}\n\
                 webrtc.gain_control = {gain_control}\n\
                 webrtc.high_pass_filter = {high_pass_filter}\n\
                 webrtc.voice_detection = {voice_detection}\n\
               }}\n\
               capture.props = {{\n\
                 node.name = \"selandia_echo_cancel_capture\"\n\
                 node.description = \"Selandia Echo-Cancel Capture\"\n\
                 node.passive = true\n\
               }}\n\
               source.props = {{\n\
                 node.name = \"{source_name}\"\n\
                 node.description = \"Selandia Noise-Suppressed Mic\"\n\
                 media.class = Audio/Source\n\
               }}\n\
               sink.props = {{\n\
                 node.name = \"{sink_name}\"\n\
                 node.description = \"Selandia Echo-Cancel Sink\"\n\
               }}\n\
               playback.props = {{\n\
                 node.name = \"selandia_echo_cancel_playback\"\n\
                 node.description = \"Selandia Echo-Cancel Playback\"\n\
                 node.passive = true\n\
               }}\n\
             }}\n\
           }}\n\
         ]\n",
        monitor_mode = opts.monitor_mode,
        noise_suppression = opts.noise_suppression,
        gain_control = opts.gain_control,
        high_pass_filter = opts.high_pass_filter,
        voice_detection = opts.voice_detection,
        source_name = SELANDIA_ECHO_CANCEL_SOURCE_NAME,
        sink_name = SELANDIA_ECHO_CANCEL_SINK_NAME,
    )
}

fn extract_spa_bool(raw: &str, key: &str) -> Option<bool> {
    for line in raw.lines() {
        let code = line.split('#').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        if let Some((lhs, rhs)) = code.split_once('=')
            && lhs.trim() == key
        {
            let val = rhs.trim().trim_end_matches(',').trim();
            if val == "true" {
                return Some(true);
            }
            if val == "false" {
                return Some(false);
            }
        }
    }
    None
}

/// Parse an existing `52-selandia-echo-cancel.conf` back into [`EchoCancelOptions`].
pub fn parse_echo_cancel_conf(raw: &str) -> Option<EchoCancelOptions> {
    if !raw.contains("libpipewire-module-echo-cancel") {
        return None;
    }
    let defaults = EchoCancelOptions::default();
    Some(EchoCancelOptions {
        noise_suppression: extract_spa_bool(raw, "webrtc.noise_suppression")
            .unwrap_or(defaults.noise_suppression),
        gain_control: extract_spa_bool(raw, "webrtc.gain_control")
            .unwrap_or(defaults.gain_control),
        high_pass_filter: extract_spa_bool(raw, "webrtc.high_pass_filter")
            .unwrap_or(defaults.high_pass_filter),
        voice_detection: extract_spa_bool(raw, "webrtc.voice_detection")
            .unwrap_or(defaults.voice_detection),
        monitor_mode: extract_spa_bool(raw, "monitor.mode").unwrap_or(defaults.monitor_mode),
    })
}

fn atomic_write_conf(path: &Path, content: &str) -> Result<(), AudioError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("conf.tmp.{}", std::process::id()));
    fs::write(&tmp, content.as_bytes())?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Pure filesystem writer/remover for `52-selandia-echo-cancel.conf` under `xdg_config_dir`.
pub fn write_echo_cancel_conf_in(
    enable: bool,
    xdg_config_dir: &Path,
    opts: &EchoCancelOptions,
) -> Result<bool, AudioError> {
    let conf_path = xdg_config_dir.join(PIPEWIRE_ECHO_CANCEL_REL);
    if !enable {
        if conf_path.is_file() {
            fs::remove_file(&conf_path)?;
        }
        return Ok(false);
    }
    let rendered = render_echo_cancel_conf(opts);
    atomic_write_conf(&conf_path, &rendered)?;
    Ok(true)
}

/// Pure testable probe of [`EchoCancelStatus`] in an isolated `xdg_config_dir`.
pub fn probe_echo_cancel_status_in(
    xdg_config_dir: &Path,
    runtime_node_active: bool,
    module_available: bool,
    webrtc_aec_available: bool,
    easyeffects: EasyEffectsStatus,
) -> EchoCancelStatus {
    let conf_path = xdg_config_dir.join(PIPEWIRE_ECHO_CANCEL_REL);
    let conf_installed = conf_path.is_file();
    let options = if conf_installed {
        fs::read_to_string(&conf_path)
            .ok()
            .and_then(|txt| parse_echo_cancel_conf(&txt))
            .unwrap_or_default()
    } else {
        EchoCancelOptions::default()
    };

    EchoCancelStatus {
        conf_installed,
        conf_path,
        module_available,
        webrtc_aec_available,
        runtime_node_active,
        options,
        easyeffects,
    }
}

async fn check_runtime_echo_cancel_source_active() -> bool {
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new("pactl")
            .args(["list", "short", "sources"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.lines().any(|line| {
        line.contains(SELANDIA_ECHO_CANCEL_SOURCE_NAME)
            || line.contains("Echo-Cancel")
            || line.contains("echo-cancel")
    })
}

/// Read-only probe of PipeWire Echo-Cancel drop-in status, module presence, live virtual source,
/// and optional `EasyEffects` status.
pub async fn probe_echo_cancel_status() -> EchoCancelStatus {
    let xdg = xdg_config_home();
    let runtime_active_fut = check_runtime_echo_cancel_source_active();
    let fs_probe_fut = tokio::task::spawn_blocking(move || {
        let (mod_ok, aec_ok) = detect_pipewire_echo_cancel_modules();
        let easyeffects = detect_easyeffects_status();
        (xdg, mod_ok, aec_ok, easyeffects)
    });

    let (runtime_node_active, fs_res) = tokio::join!(runtime_active_fut, fs_probe_fut);
    let (xdg, mod_ok, aec_ok, easyeffects) = fs_res.unwrap_or_else(|_| {
        (
            xdg_config_home(),
            false,
            false,
            EasyEffectsStatus::default(),
        )
    });

    probe_echo_cancel_status_in(&xdg, runtime_node_active, mod_ok, aec_ok, easyeffects)
}

/// Atomically enable, reconfigure, or disable `52-selandia-echo-cancel.conf` and gracefully run
/// `systemctl --user try-restart pipewire.service` (returning a clean notice if systemd user
/// session is unavailable).
pub async fn apply_echo_cancel_guard(
    enable: bool,
    opts: EchoCancelOptions,
) -> Result<EchoCancelApplyOutcome, AudioError> {
    let xdg = xdg_config_home();
    let conf_path = xdg.join(PIPEWIRE_ECHO_CANCEL_REL);

    let conf_written = tokio::task::spawn_blocking(move || {
        write_echo_cancel_conf_in(enable, &xdg, &opts)
    })
    .await
    .map_err(|e| AudioError::Io(std::io::Error::other(e.to_string())))??;

    let (service_restarted, restart_notice) = match tokio::time::timeout(
        Duration::from_secs(SYSTEMCTL_TIMEOUT_SECS),
        Command::new("systemctl")
            .args(["--user", "try-restart", "pipewire.service"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
    .await
    {
        Ok(Ok(out)) if out.status.success() => (true, None),
        Ok(Ok(out)) => {
            let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
            (
                false,
                Some(if err_txt.is_empty() {
                    format!("systemctl exited with {}", out.status)
                } else {
                    err_txt
                }),
            )
        }
        Ok(Err(err)) => (false, Some(err.to_string())),
        Err(_) => (
            false,
            Some("systemctl --user try-restart pipewire.service timed out".to_string()),
        ),
    };

    Ok(EchoCancelApplyOutcome {
        enabled: enable,
        conf_path,
        conf_written,
        service_restarted,
        restart_notice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    const SAMPLE_CARDS_JSON: &str = r#"[
      {
        "index": 54,
        "name": "alsa_card.pci-0000_04_00.0",
        "driver": "alsa",
        "properties": {
          "device.api": "alsa",
          "device.bus": "pci",
          "device.description": "HDA Intel PCH",
          "alsa.mixer_name": "Intel Battlemage HDMI",
          "device.icon_name": "audio-card-analog-pci"
        },
        "profiles": {
          "off": { "description": "Off", "sinks": 0, "sources": 0, "priority": 0, "available": true },
          "output:hdmi-stereo": { "description": "Digital Stereo (HDMI) Output", "sinks": 1, "sources": 0, "priority": 5900, "available": true },
          "output:hdmi-surround-extra1": { "description": "Digital Surround 5.1 (HDMI 2) Output", "sinks": 1, "sources": 0, "priority": 600, "available": false },
          "pro-audio": { "description": "Pro Audio", "sinks": 4, "sources": 0, "priority": 1, "available": true }
        },
        "active_profile": "output:hdmi-stereo"
      },
      {
        "index": 55,
        "name": "alsa_card.usb-Test_DAC_Audio-00",
        "driver": "alsa",
        "properties": {
          "device.api": "alsa",
          "device.bus": "usb",
          "device.description": "Reference USB DAC",
          "device.icon_name": "audio-card-analog-usb"
        },
        "profiles": {
          "off": { "description": "Off", "sinks": 0, "sources": 0, "priority": 0, "available": true },
          "output:analog-stereo+input:analog-stereo": { "description": "Analog Stereo Duplex", "sinks": 1, "sources": 1, "priority": 6565, "available": true },
          "pro-audio": { "description": "Pro Audio", "sinks": 2, "sources": 1, "priority": 1, "available": true }
        },
        "active_profile": "output:analog-stereo+input:analog-stereo"
      },
      {
        "index": 61,
        "name": "bluez_card.AA_BB_CC_11_22_33",
        "driver": "bluez5",
        "properties": {
          "device.api": "bluez5",
          "device.bus": "bluetooth",
          "device.description": "WH-1000XM5",
          "api.bluez5.address": "AA:BB:CC:11:22:33",
          "device.icon_name": "audio-headphones"
        },
        "profiles": {
          "off": { "description": "Off", "sinks": 0, "sources": 0, "priority": 0, "available": true },
          "a2dp-sink-ldac": { "description": "High Fidelity Playback (A2DP Sink, codec LDAC)", "sinks": 1, "sources": 0, "priority": 24, "available": true },
          "a2dp-sink-aac": { "description": "High Fidelity Playback (A2DP Sink, codec AAC)", "sinks": 1, "sources": 0, "priority": 20, "available": true },
          "a2dp-sink-sbc_xq": { "description": "High Fidelity Playback (A2DP Sink, codec SBC-XQ)", "sinks": 1, "sources": 0, "priority": 18, "available": true },
          "headset-head-unit": { "description": "Handsfree Head Unit (HFP)", "sinks": 1, "sources": 1, "priority": 1, "available": true }
        },
        "active_profile": "a2dp-sink-ldac"
      }
    ]"#;

    #[test]
    fn parses_cards_buses_bluetooth_codecs_and_sorts_deterministically() {
        let cards = parse_pactl_cards_json(SAMPLE_CARDS_JSON).unwrap();
        assert_eq!(cards.len(), 3);

        // Bluetooth card sorted first, then USB, then HDMI/DP
        assert_eq!(cards[0].bus, AudioCardBus::Bluetooth);
        assert_eq!(cards[0].name, "bluez_card.AA_BB_CC_11_22_33");
        assert_eq!(cards[0].description, "WH-1000XM5");
        assert_eq!(
            cards[0].bluetooth_address.as_deref(),
            Some("AA:BB:CC:11:22:33")
        );
        assert_eq!(cards[0].active_profile.as_deref(), Some("a2dp-sink-ldac"));
        assert_eq!(
            cards[0].active_profile_info().and_then(|p| p.bluetooth_codec),
            Some(BluetoothCodecKind::Ldac)
        );
        // Profiles sorted by availability + priority descending + `off` last
        let bt_names: Vec<&str> = cards[0].profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            bt_names,
            vec![
                "a2dp-sink-ldac",
                "a2dp-sink-aac",
                "a2dp-sink-sbc_xq",
                "headset-head-unit",
                "off"
            ]
        );

        assert_eq!(cards[1].bus, AudioCardBus::Usb);
        assert_eq!(cards[1].description, "Reference USB DAC");

        assert_eq!(cards[2].bus, AudioCardBus::HdmiDisplayPort);
        assert_eq!(cards[2].name, "alsa_card.pci-0000_04_00.0");
        // Unavailable HDMI profile appears after available ones and before `off` (or after `off` since `available` is primary sort)
        let hdmi_avail: Vec<&str> = cards[2]
            .profiles
            .iter()
            .filter(|p| p.available)
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(hdmi_avail, vec!["output:hdmi-stereo", "pro-audio", "off"]);
    }

    #[test]
    fn rejects_invalid_card_and_profile_identifiers() {
        assert!(build_set_card_profile_args("bluez_card.AA_BB", "a2dp-sink-ldac").is_ok());
        assert!(
            build_set_card_profile_args(
                "alsa_card.pci-0000_80_1f.3",
                "output:analog-stereo+input:analog-stereo"
            )
            .is_ok()
        );

        for bad in [
            "",
            " ",
            "card with spaces",
            "-flag-injection",
            "card;rm -rf /",
            "card\nnewline",
            "../etc/passwd",
            "a2dp-sink-ldac ",
        ] {
            assert!(
                validate_card_name(bad).is_err(),
                "expected invalid card rejected: {bad:?}"
            );
            assert!(
                validate_profile_name(bad).is_err(),
                "expected invalid profile rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn classifies_all_common_bluetooth_codecs() {
        assert_eq!(
            BluetoothCodecKind::from_profile_name("a2dp-sink-ldac"),
            Some(BluetoothCodecKind::Ldac)
        );
        assert_eq!(
            BluetoothCodecKind::from_profile_name("a2dp-sink-aptx_hd"),
            Some(BluetoothCodecKind::AptxHd)
        );
        assert_eq!(
            BluetoothCodecKind::from_profile_name("a2dp-sink-aptx"),
            Some(BluetoothCodecKind::Aptx)
        );
        assert_eq!(
            BluetoothCodecKind::from_profile_name("a2dp-sink-aac"),
            Some(BluetoothCodecKind::Aac)
        );
        assert_eq!(
            BluetoothCodecKind::from_profile_name("a2dp-sink-sbc_xq"),
            Some(BluetoothCodecKind::SbcXq)
        );
        assert_eq!(
            BluetoothCodecKind::from_profile_name("a2dp-sink-sbc"),
            Some(BluetoothCodecKind::Sbc)
        );
        assert_eq!(
            BluetoothCodecKind::from_profile_name("headset-head-unit-msbc"),
            Some(BluetoothCodecKind::HeadsetUnit)
        );
        assert_eq!(BluetoothCodecKind::from_profile_name("off"), None);
        assert_eq!(BluetoothCodecKind::from_profile_name("pro-audio"), None);
    }

    #[test]
    fn echo_cancel_dropin_roundtrips_and_toggles_cleanly_in_temp_dir() {
        let tmp = std::env::temp_dir().join(format!(
            "selandia-echo-cancel-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let custom = EchoCancelOptions {
            noise_suppression: true,
            gain_control: false,
            high_pass_filter: true,
            voice_detection: false,
            monitor_mode: true,
        };

        let written = write_echo_cancel_conf_in(true, &tmp, &custom).unwrap();
        assert!(written);

        let conf_path = tmp.join(PIPEWIRE_ECHO_CANCEL_REL);
        let txt = fs::read_to_string(&conf_path).unwrap();
        assert!(txt.contains("libpipewire-module-echo-cancel"));
        assert!(txt.contains("flags = [ ifexists nofail ]"));
        assert!(txt.contains("library.name = aec/libspa-aec-webrtc"));
        assert!(txt.contains("webrtc.noise_suppression = true"));
        assert!(txt.contains("webrtc.gain_control = false"));

        let parsed = parse_echo_cancel_conf(&txt).unwrap();
        assert_eq!(parsed, custom);

        let status = probe_echo_cancel_status_in(
            &tmp,
            true,
            true,
            true,
            EasyEffectsStatus::default(),
        );
        assert!(status.conf_installed);
        assert!(status.is_supported());
        assert!(status.runtime_node_active);
        assert_eq!(status.options, custom);

        let disabled = write_echo_cancel_conf_in(false, &tmp, &custom).unwrap();
        assert!(!disabled);
        assert!(!conf_path.exists());

        // Idempotent disable when file already absent
        assert!(!write_echo_cancel_conf_in(false, &tmp, &custom).unwrap());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_echo_cancel_modules_and_easyeffects_in_isolated_dirs() {
        let tmp = std::env::temp_dir().join(format!(
            "selandia-easyeffects-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let bin_dir = tmp.join("bin");
        let pw_dir = tmp.join("pw");
        let aec_dir = tmp.join("aec");
        let proc_dir = tmp.join("proc");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&pw_dir).unwrap();
        fs::create_dir_all(&aec_dir).unwrap();
        fs::create_dir_all(proc_dir.join("1234")).unwrap();

        let (m0, a0) = detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]);
        assert!(!m0 && !a0);

        fs::write(pw_dir.join("libpipewire-module-echo-cancel.so"), b"").unwrap();
        fs::write(aec_dir.join("libspa-aec-webrtc.so"), b"").unwrap();
        let (m1, a1) = detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]);
        assert!(m1 && a1);

        let ee_bin = bin_dir.join("easyeffects");
        fs::write(&ee_bin, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&ee_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(proc_dir.join("1234/comm"), b"easyeffects\n").unwrap();

        let pv = OsString::from(bin_dir.as_os_str());
        let ee = detect_easyeffects_status_in(Some(&pv), &[], &proc_dir);
        assert!(ee.installed);
        assert_eq!(ee.binary_path, Some(ee_bin));
        assert!(ee.running);

        let flatpak_dir = tmp.join("flatpak/bin");
        fs::create_dir_all(&flatpak_dir).unwrap();
        fs::write(flatpak_dir.join("com.github.wwmm.easyeffects"), b"#!/bin/sh\n").unwrap();
        let ee_fp = detect_easyeffects_status_in(None, &[&flatpak_dir], &proc_dir);
        assert!(ee_fp.installed);
        assert!(ee_fp.flatpak_installed);
        assert!(ee_fp.binary_path.is_none());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn malformed_cards_json_and_monitor_false_roundtrip_handle_gracefully() {
        assert!(parse_pactl_cards_json("not json").is_err());
        assert!(parse_pactl_cards_json("{\"unexpected\": 1}").is_err());
        assert_eq!(parse_pactl_cards_json("[]").unwrap().len(), 0);

        let opts = EchoCancelOptions {
            noise_suppression: false,
            gain_control: true,
            high_pass_filter: false,
            voice_detection: true,
            monitor_mode: false,
        };
        let conf = render_echo_cancel_conf(&opts);
        assert_eq!(parse_echo_cancel_conf(&conf), Some(opts));
        assert_eq!(parse_echo_cancel_conf("# unrelated config\n"), None);
    }

    #[tokio::test]
    async fn live_readonly_card_and_echo_cancel_probes_succeed_without_mutation() {
        let probe = probe_audio_cards_status().await;
        if probe.pactl_available && probe.pipewire_online {
            for card in &probe.cards {
                assert!(!card.name.is_empty());
                assert!(!card.description.is_empty());
                assert!(!card.profiles.is_empty());
            }
        }
        let ec = probe_echo_cancel_status().await;
        assert!(ec.conf_path.ends_with(PIPEWIRE_ECHO_CANCEL_REL));
    }
}
