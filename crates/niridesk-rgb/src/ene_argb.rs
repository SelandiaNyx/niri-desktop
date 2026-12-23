//! Driver 1 — ENE Technology, Inc. MS-ARGB (`0cf2:7750`) motherboard ARGB USB HID controller.
//!
//! Host Report Descriptor (verified read-only on `/sys/class/hidraw/hidraw5/device/report_descriptor`):
//! ```text
//! 06 72 ff       Usage Page (Vendor Defined 0xFF72)
//! 09 a1          Usage (0xA1)
//! a1 01          Collection (Application)
//!   85 ec          Report ID (0xEC)
//!   09 10          Usage (0x10)
//!   15 00 26 ff 00 Logical Min (0), Logical Max (255)
//!   75 08 95 40    Report Size (8 bits), Report Count (64 bytes)
//!   81 02          Input (Data, Var, Abs)
//!   09 11          Usage (0x11)
//!   15 00 26 ff 00 Logical Min (0), Logical Max (255)
//!   75 08 95 40    Report Size (8 bits), Report Count (64 bytes)
//!   91 02          Output (Data, Var, Abs)
//! c0             End Collection
//! ```
//!
//! Every HID wire packet is strictly 65 bytes: `[0xEC, ...64 payload bytes]`.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::RgbError;
use crate::hidraw::{HidTransport, format_hex_bytes};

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

    /// Parse `#RRGGBB` or `RRGGBB` (case-insensitive).
    pub fn from_hex(raw: &str) -> Result<Self, RgbError> {
        let trimmed = raw.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if hex.len() != 6 || !hex.is_ascii() {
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
    fn blank(cmd: u8, description: impl Into<String>) -> Self {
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

/// Build the `0xEC 0x82` firmware version query packet (65 bytes).
pub fn build_firmware_query_packet() -> EnePacket {
    EnePacket::blank(ENE_CMD_QUERY_FIRMWARE, "ENE MS-ARGB query firmware version (0x82)")
}

/// Build the `0xEC 0xB0` hardware configuration table query packet (65 bytes).
pub fn build_config_table_query_packet() -> EnePacket {
    EnePacket::blank(ENE_CMD_QUERY_CONFIG, "ENE MS-ARGB query config table (0xB0)")
}

/// Build a single `0xEC 0x35` effect mode select packet (65 bytes).
pub fn build_effect_packet(channel: u8, mode: RgbMode, shutdown_effect: bool) -> EnePacket {
    let mut pkt = EnePacket::blank(
        ENE_CMD_SET_EFFECT,
        format!(
            "ENE MS-ARGB set effect channel={channel} mode={} (0x{:02x})",
            mode.as_str(),
            mode.wire_code()
        ),
    );
    pkt.bytes[2] = channel;
    pkt.bytes[3] = 0x00;
    pkt.bytes[4] = u8::from(shutdown_effect);
    pkt.bytes[5] = mode.wire_code();
    pkt
}

/// Compute the 16-bit LED enable mask for `0xEC 0x36` effect color packets.
pub fn effect_led_mask(start_led: u8, led_count: u8) -> u16 {
    if led_count == 0 || start_led >= ENE_MAX_EFFECT_LEDS {
        return 0;
    }
    let clamped_count = led_count.min(ENE_MAX_EFFECT_LEDS - start_led);
    let raw: u32 = ((1u32 << clamped_count) - 1) << start_led;
    (raw & 0xFFFF) as u16
}

/// Build a `0xEC 0x36` effect color packet setting `led_count` LEDs starting at `start_led`.
pub fn build_effect_color_packet(
    start_led: u8,
    led_count: u8,
    color: RgbColor,
    shutdown_effect: bool,
) -> Result<EnePacket, RgbError> {
    if led_count == 0 || led_count > ENE_MAX_EFFECT_LEDS {
        return Err(RgbError::OutOfRange {
            name: "led_count",
            value: u64::from(led_count),
            min: 1,
            max: u64::from(ENE_MAX_EFFECT_LEDS),
        });
    }
    if usize::from(start_led) + usize::from(led_count) > usize::from(ENE_MAX_EFFECT_LEDS) {
        return Err(RgbError::OutOfRange {
            name: "start_led + led_count",
            value: u64::from(start_led) + u64::from(led_count),
            min: 1,
            max: u64::from(ENE_MAX_EFFECT_LEDS),
        });
    }

    let mask = effect_led_mask(start_led, led_count);
    let mut pkt = EnePacket::blank(
        ENE_CMD_SET_EFFECT_COLOR,
        format!(
            "ENE MS-ARGB set effect color mask=0x{mask:04x} leds={start_led}..{} color={color}",
            start_led + led_count
        ),
    );
    pkt.bytes[2] = (mask >> 8) as u8;
    pkt.bytes[3] = (mask & 0xFF) as u8;
    pkt.bytes[4] = u8::from(shutdown_effect);

    for idx in 0..usize::from(led_count) {
        let base = 5 + (usize::from(start_led) + idx) * 3;
        pkt.bytes[base] = color.r;
        pkt.bytes[base + 1] = color.g;
        pkt.bytes[base + 2] = color.b;
    }

    Ok(pkt)
}

/// Build a `0xEC 0x3F 0x55` commit packet (65 bytes) persisting/applying hardware effect state.
pub fn build_commit_packet() -> EnePacket {
    let mut pkt = EnePacket::blank(ENE_CMD_COMMIT, "ENE MS-ARGB commit state (0x3F 0x55)");
    pkt.bytes[2] = ENE_CMD_COMMIT_MAGIC;
    pkt
}

/// Build the full ordered 65-byte packet sequence for setting a mode + brightness-scaled color.
pub fn build_set_mode_packets(
    channel: u8,
    mode: RgbMode,
    color: RgbColor,
    brightness: u8,
    led_count: u8,
    commit: bool,
) -> Result<(RgbColor, Vec<EnePacket>), RgbError> {
    if brightness > 100 {
        return Err(RgbError::OutOfRange {
            name: "brightness",
            value: u64::from(brightness),
            min: 0,
            max: 100,
        });
    }

    let effective_color = match mode {
        RgbMode::Off => RgbColor::OFF,
        RgbMode::Static | RgbMode::Breath | RgbMode::Direct => color.scale_brightness(brightness)?,
    };

    let mut packets = Vec::with_capacity(3);
    packets.push(build_effect_packet(channel, mode, false));

    if mode != RgbMode::Direct {
        packets.push(build_effect_color_packet(
            0,
            led_count,
            effective_color,
            false,
        )?);
    }

    if commit {
        packets.push(build_commit_packet());
    }

    Ok((effective_color, packets))
}

/// Build chunked `0xEC 0x40` direct per-LED streaming packets (20 LEDs/packet, apply flag on final chunk).
pub fn build_direct_packets(
    direct_channel: u8,
    colors: &[RgbColor],
) -> Result<Vec<EnePacket>, RgbError> {
    if colors.is_empty() || colors.len() > 512 {
        return Err(RgbError::OutOfRange {
            name: "colors.len",
            value: colors.len() as u64,
            min: 1,
            max: 512,
        });
    }

    let mut packets = Vec::new();
    let total = colors.len();
    let mut configured = 0usize;

    while configured < total {
        let remaining = total - configured;
        let chunk_len = remaining.min(ENE_LEDS_PER_DIRECT_PACKET);
        let is_last = configured + chunk_len == total;

        let mut cmd_flags = direct_channel;
        let offset = if configured > 255 {
            cmd_flags |= ENE_DIRECT_OVERFLOW_FLAG;
            (configured - 256) as u8
        } else {
            configured as u8
        };
        if is_last {
            cmd_flags |= ENE_DIRECT_APPLY_FLAG;
        }

        let mut pkt = EnePacket::blank(
            ENE_CMD_DIRECT,
            format!(
                "ENE MS-ARGB direct ch={direct_channel} offset={configured} count={chunk_len}{}",
                if is_last { " [apply]" } else { "" }
            ),
        );
        pkt.bytes[2] = cmd_flags;
        pkt.bytes[3] = offset;
        pkt.bytes[4] = chunk_len as u8;

        for (i, c) in colors[configured..configured + chunk_len].iter().enumerate() {
            let base = 5 + i * 3;
            pkt.bytes[base] = c.r;
            pkt.bytes[base + 1] = c.g;
            pkt.bytes[base + 2] = c.b;
        }

        packets.push(pkt);
        configured += chunk_len;
    }

    Ok(packets)
}

/// Build a dry-run plan without opening or writing to any `/dev/hidraw*` node.
pub fn plan_set_mode_dry_run(
    channel: u8,
    mode: RgbMode,
    color: RgbColor,
    brightness: u8,
    led_count: u8,
    device_path: Option<PathBuf>,
) -> Result<EneArgbPlan, RgbError> {
    let (effective_color, packets) =
        build_set_mode_packets(channel, mode, color, brightness, led_count, true)?;
    Ok(EneArgbPlan {
        channel,
        mode,
        requested_color: color,
        effective_color,
        brightness,
        led_count,
        dry_run: true,
        device_path,
        packets: packets.iter().map(EnePacket::summary).collect(),
    })
}

/// ENE MS-ARGB (`0cf2:7750`) controller over any [`HidTransport`].
pub struct EneArgbController<T: HidTransport> {
    transport: T,
}

impl<T: HidTransport> EneArgbController<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Transmit a single 65-byte ENE `0xEC` HID Output Report.
    pub fn send_packet(&mut self, packet: &EnePacket) -> Result<usize, RgbError> {
        let written = self.transport.write_output_report(&packet.bytes)?;
        if written != ENE_PACKET_LEN {
            return Err(RgbError::ShortTransfer {
                expected: ENE_PACKET_LEN,
                actual: written,
            });
        }
        Ok(written)
    }

    /// Apply a lighting mode (`static`, `breath`, or `off`) and brightness-scaled color on `channel`.
    pub fn apply_mode(
        &mut self,
        channel: u8,
        mode: RgbMode,
        color: RgbColor,
        brightness: u8,
        led_count: u8,
    ) -> Result<EneArgbPlan, RgbError> {
        let (effective_color, packets) =
            build_set_mode_packets(channel, mode, color, brightness, led_count, true)?;
        for pkt in &packets {
            self.send_packet(pkt)?;
        }
        Ok(EneArgbPlan {
            channel,
            mode,
            requested_color: color,
            effective_color,
            brightness,
            led_count,
            dry_run: false,
            device_path: Some(self.transport.device_path().to_path_buf()),
            packets: packets.iter().map(EnePacket::summary).collect(),
        })
    }

    /// Stream per-LED RGB colors on a direct ARGB channel (`0xEC 0x40`).
    pub fn send_direct(
        &mut self,
        direct_channel: u8,
        colors: &[RgbColor],
    ) -> Result<Vec<EnePacketSummary>, RgbError> {
        let packets = build_direct_packets(direct_channel, colors)?;
        for pkt in &packets {
            self.send_packet(pkt)?;
        }
        Ok(packets.iter().map(EnePacket::summary).collect())
    }
}
