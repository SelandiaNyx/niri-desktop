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
        let mut low = String::with_capacity(profile_name.len());
        for ch in profile_name.chars() {
            if !crate::text_sanitize::is_bidi_or_invisible_format(ch) {
                low.push(ch);
            }
        }
        low.make_ascii_lowercase();
        let low = low.trim();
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
