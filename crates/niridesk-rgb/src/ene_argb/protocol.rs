//! ENE MS-ARGB (`0cf2:7750`) wire protocol constants, color/mode types, and 65-byte framing.
//!
//! - **What this file owns**: Hardware VID/PID/usage/report constants, [`RgbColor`] hex and
//!   brightness math, [`RgbMode`] wire codes, the strictly 65-byte [`EnePacket`] container, and
//!   serializable summary/plan types ([`EnePacketSummary`], [`EneArgbPlan`]).
//! - **Does NOT own**: Multi-packet command sequencing (`effects`) or transport I/O (`controller`).
//! - **Safety boundaries**: Pure safe Rust with no filesystem, ioctl, or device access; brightness
//!   scaling rejects values outside `0..=100` and hex parsing requires exact 6-digit ASCII RGB.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::RgbError;
use crate::hidraw::format_hex_bytes;

/// USB Vendor ID for ENE Technology, Inc.
pub const ENE_VID: u16 = 0x0CF2;
/// USB Product ID for ENE MS-ARGB controller (MAXSUN MS-iCraft Z890 Vertex).
pub const ENE_MS_ARGB_PID: u16 = 0x7750;
/// Verified HID Vendor Usage Page from `/dev/hidraw5` report descriptor.
pub const ENE_USAGE_PAGE: u16 = 0xFF72;
/// Verified HID Application Usage from `/dev/hidraw5` report descriptor.
pub const ENE_USAGE: u16 = 0x00A1;
/// Verified HID Report ID from `/dev/hidraw5` report descriptor (`85 ec`).
pub const ENE_REPORT_ID: u8 = 0xEC;
/// Verified HID payload byte count (`95 40` = 64 bytes).
pub const ENE_PAYLOAD_LEN: usize = 64;
/// Total Linux `hidraw` Output/Input report length (`1 byte Report ID + 64 bytes payload`).
pub const ENE_PACKET_LEN: usize = 65;

/// ENE / Aura 0xEC command opcodes.
pub const ENE_CMD_SET_EFFECT: u8 = 0x35;
pub const ENE_CMD_SET_EFFECT_COLOR: u8 = 0x36;
pub const ENE_CMD_COMMIT: u8 = 0x3F;
pub const ENE_CMD_COMMIT_MAGIC: u8 = 0x55;
pub const ENE_CMD_DIRECT: u8 = 0x40;
pub const ENE_CMD_QUERY_FIRMWARE: u8 = 0x82;
pub const ENE_CMD_QUERY_CONFIG: u8 = 0xB0;

/// Direct-mode flags and chunk limit (`20` RGB triplets = 60 bytes in bytes `5..65`).
pub const ENE_DIRECT_APPLY_FLAG: u8 = 0x80;
pub const ENE_DIRECT_OVERFLOW_FLAG: u8 = 0x10;
pub const ENE_LEDS_PER_DIRECT_PACKET: usize = 20;

/// Maximum LEDs addressable in a single `0x36` effect-color bitmask packet (16-bit mask).
pub const ENE_MAX_EFFECT_LEDS: u8 = 16;

/// 24-bit sRGB color for hardware LED control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const OFF: Self = Self { r: 0, g: 0, b: 0 };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parse `#RRGGBB` or `RRGGBB` (case-insensitive ASCII hex digits only).
    pub fn from_hex(raw: &str) -> Result<Self, RgbError> {
        let trimmed = raw.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        // Require ASCII hex digits up front: `u8::from_str_radix` accepts a leading `+`
        // (e.g. `"+a+b+c"`), which would otherwise decode as `RgbColor::new(0x0A, 0x0B, 0x0C)`.
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(RgbError::InvalidColor(raw.to_string()));
        }
        let r = u8::from_str_radix(&hex[0..2], 16)
            .map_err(|_| RgbError::InvalidColor(raw.to_string()))?;
        let g = u8::from_str_radix(&hex[2..4], 16)
            .map_err(|_| RgbError::InvalidColor(raw.to_string()))?;
        let b = u8::from_str_radix(&hex[4..6], 16)
            .map_err(|_| RgbError::InvalidColor(raw.to_string()))?;
        Ok(Self { r, g, b })
    }

    /// Render as lowercase `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Scale RGB channels by brightness percentage `0..=100` with nearest-integer rounding.
    pub fn scale_brightness(self, brightness: u8) -> Result<Self, RgbError> {
        if brightness > 100 {
            return Err(RgbError::OutOfRange {
                name: "brightness",
                value: u64::from(brightness),
                min: 0,
                max: 100,
            });
        }
        // Round half-up in integer space (`u16` max `255 * 100 + 50 = 25_550` never overflows).
        let scale = |c: u8| -> u8 { ((u16::from(c) * u16::from(brightness) + 50) / 100) as u8 };
        Ok(Self {
            r: scale(self.r),
            g: scale(self.g),
            b: scale(self.b),
        })
    }
}

impl fmt::Display for RgbColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

impl From<niridesk_design::Rgb> for RgbColor {
    fn from(c: niridesk_design::Rgb) -> Self {
        Self::new(c.r, c.g, c.b)
    }
}

impl From<RgbColor> for niridesk_design::Rgb {
    fn from(c: RgbColor) -> Self {
        Self::new(c.r, c.g, c.b)
    }
}

/// Supported lighting modes for the ENE MS-ARGB controller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RgbMode {
    Off,
    #[default]
    Static,
    Breath,
    Direct,
}

impl RgbMode {
    /// Wire mode byte sent in `0xEC 0x35` (`CMD_SET_EFFECT`).
    pub const fn wire_code(self) -> u8 {
        match self {
            Self::Off => 0x00,
            Self::Static => 0x01,
            Self::Breath => 0x02,
            Self::Direct => 0xFF,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Static => "static",
            Self::Breath => "breath",
            Self::Direct => "direct",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "off" | "disabled" => Some(Self::Off),
            "static" | "solid" => Some(Self::Static),
            "breath" | "breathing" | "pulse" => Some(Self::Breath),
            "direct" => Some(Self::Direct),
            _ => None,
        }
    }
}

/// A single framed 65-byte ENE `0xEC` HID Output Report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnePacket {
    pub bytes: [u8; ENE_PACKET_LEN],
    pub description: String,
}

impl EnePacket {
    /// Allocate a zero-padded 65-byte packet with Report ID `0xEC` and opcode `cmd`.
    pub(super) fn blank(cmd: u8, description: impl Into<String>) -> Self {
        let mut bytes = [0u8; ENE_PACKET_LEN];
        bytes[0] = ENE_REPORT_ID;
        bytes[1] = cmd;
        Self {
            bytes,
            description: description.into(),
        }
    }

    /// Report ID (always `0xEC`).
    pub const fn report_id(&self) -> u8 {
        self.bytes[0]
    }

    /// Command opcode byte (`bytes[1]`).
    pub const fn command(&self) -> u8 {
        self.bytes[1]
    }

    /// Format full 65-byte packet as space-separated hex.
    pub fn format_hex(&self) -> String {
        format_hex_bytes(&self.bytes)
    }

    /// Build a serializable summary for dry-run output or telemetry.
    pub fn summary(&self) -> EnePacketSummary {
        EnePacketSummary {
            report_id: self.report_id(),
            command: self.command(),
            len: self.bytes.len(),
            description: self.description.clone(),
            hex: self.format_hex(),
        }
    }
}

/// JSON-friendly summary of an ENE `0xEC` HID packet (for `--dry-run` and Studio UI previews).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnePacketSummary {
    pub report_id: u8,
    pub command: u8,
    pub len: usize,
    pub description: String,
    pub hex: String,
}

/// High-level execution or dry-run plan for an ENE MS-ARGB operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EneArgbPlan {
    pub channel: u8,
    pub mode: RgbMode,
    pub requested_color: RgbColor,
    pub effective_color: RgbColor,
    pub brightness: u8,
    pub led_count: u8,
    pub dry_run: bool,
    pub device_path: Option<PathBuf>,
    pub packets: Vec<EnePacketSummary>,
}
