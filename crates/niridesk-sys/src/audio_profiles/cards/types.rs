//! Data models and localized display labels for PipeWire/PulseAudio audio cards, selectable
//! profiles, and Bluetooth codecs.
//!
//! Does NOT own identifier validation ([`super::validate`]), JSON parsing ([`super::parse`]), or
//! `libpulse` I/O ([`super::probe`]).

use serde::{Deserialize, Serialize};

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

/// Profile names reported by the local audio service. A generic mode
/// identifies a transport, never the codec negotiated over the air.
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
    AptxLl,
    FastStream,
    Opus,
    Msbc,
    Cvsd,
    Bap,
    Lc3,
}

impl BluetoothCodecKind {
    pub fn from_profile_name(profile_name: &str) -> Option<Self> {
        // Never manufacture a known vendor identifier by stripping invisible
        // characters or substring-matching an unrelated custom profile.
        super::validate::validate_profile_name(profile_name).ok()?;
        Some(
            match profile_name.to_ascii_lowercase().replace('_', "-").as_str() {
                "a2dp-sink" => Self::Other,
                "a2dp-sink-ldac" => Self::Ldac,
                "a2dp-sink-aptx-hd" => Self::AptxHd,
                "a2dp-sink-aptx-ll" => Self::AptxLl,
                "a2dp-sink-aptx" => Self::Aptx,
                "a2dp-sink-aac" => Self::Aac,
                "a2dp-sink-sbc-xq" => Self::SbcXq,
                "a2dp-sink-sbc" => Self::Sbc,
                "a2dp-sink-faststream" => Self::FastStream,
                "a2dp-sink-opus" | "a2dp-sink-opus-05" => Self::Opus,
                "headset-head-unit" | "handsfree-head-unit" => Self::HeadsetUnit,
                "headset-head-unit-msbc" | "handsfree-head-unit-msbc" => Self::Msbc,
                "headset-head-unit-cvsd" | "handsfree-head-unit-cvsd" => Self::Cvsd,
                "bap-sink" => Self::Bap,
                "bap-sink-lc3" => Self::Lc3,
                // Unknown and duplex variants remain available by raw profile
                // name. A codec-only shortcut could hide an input change.
                _ => return None,
            },
        )
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Ldac => "LDAC",
            Self::AptxHd => "aptX HD",
            Self::Aptx => "aptX",
            Self::Aac => "AAC",
            Self::SbcXq => "SBC-XQ",
            Self::Sbc => "SBC",
            Self::HeadsetUnit => "HFP/HSP",
            Self::Other => "A2DP",
            Self::AptxLl => "aptX LL",
            Self::FastStream => "FastStream",
            Self::Opus => "Opus",
            Self::Msbc => "mSBC",
            Self::Cvsd => "CVSD",
            Self::Bap => "BAP",
            Self::Lc3 => "LC3",
        }
    }

    pub const fn is_a2dp_playback(self) -> bool {
        !matches!(
            self,
            Self::HeadsetUnit | Self::Msbc | Self::Cvsd | Self::Bap | Self::Lc3
        )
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
