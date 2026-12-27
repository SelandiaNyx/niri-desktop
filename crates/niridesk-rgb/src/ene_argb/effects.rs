//! Pure ENE MS-ARGB (`0cf2:7750`) packet builders, effect masks, direct chunking, and dry-run plans.
//!
//! - **What this file owns**: Constructing 65-byte `0xEC` query, effect (`0x35`), effect-color
//!   (`0x36`), commit (`0x3F 0x55`), and chunked direct-streaming (`0x40`) packets, plus
//!   brightness-scaled mode sequences and side-effect-free dry-run plans.
//! - **Does NOT own**: Wire constants/types (`protocol`) or HID transport I/O (`controller`).
//! - **Safety boundaries**: Pure safe Rust with strict range checks (`channel <= 7`, `brightness <= 100`,
//!   `start_led + led_count <= 16` for `0x36`, `1..=512` LEDs for `0x40`); never opens devices.

use std::path::PathBuf;

use crate::error::RgbError;

use super::protocol::{
    ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC, ENE_CMD_DIRECT, ENE_CMD_QUERY_CONFIG,
    ENE_CMD_QUERY_FIRMWARE, ENE_CMD_SET_EFFECT, ENE_CMD_SET_EFFECT_COLOR, ENE_DIRECT_APPLY_FLAG,
    ENE_DIRECT_OVERFLOW_FLAG, ENE_LEDS_PER_DIRECT_PACKET, ENE_MAX_EFFECT_LEDS, EneArgbPlan,
    EnePacket, RgbColor, RgbMode,
};

/// Build the `0xEC 0x82` firmware version query packet (65 bytes).
pub fn build_firmware_query_packet() -> EnePacket {
    EnePacket::blank(
        ENE_CMD_QUERY_FIRMWARE,
        "ENE MS-ARGB query firmware version (0x82)",
    )
}

/// Build the `0xEC 0xB0` hardware configuration table query packet (65 bytes).
pub fn build_config_table_query_packet() -> EnePacket {
    EnePacket::blank(
        ENE_CMD_QUERY_CONFIG,
        "ENE MS-ARGB query config table (0xB0)",
    )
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
    // Compute in `u32` so shifting 16 LEDs (`1u32 << 16`) never overflows before masking.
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
    if channel > 7 {
        return Err(RgbError::OutOfRange {
            name: "channel",
            value: u64::from(channel),
            min: 0,
            max: 7,
        });
    }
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
        // Offset byte only holds `0..=255`; LEDs at index `>= 256` set overflow bit `0x10`.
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
