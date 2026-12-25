//! Driver 1 — ENE Technology, Inc. MS-ARGB (`0cf2:7750`) motherboard ARGB USB HID controller.
//!
//! - **What this module owns**: Wire constants, color/mode types, 65-byte `0xEC` Output Report
//!   framing, pure packet builders (query, effect, commit, 20-LED chunked direct streaming),
//!   dry-run planning, and [`EneArgbController`] over any [`crate::hidraw::HidTransport`].
//! - **Does NOT own**: `/sys/class/hidraw` discovery or report descriptor decoding (owned by
//!   sibling modules `probe` and `descriptor`), live `hidraw` FFI (`hidraw`), or theme file reads
//!   (`theme_sync`).
//! - **Safety boundaries**: Every HID wire packet is strictly 65 bytes (`[0xEC, ...64 payload]`),
//!   all channel/brightness/LED-count bounds return typed [`crate::error::RgbError`] errors, and
//!   [`plan_set_mode_dry_run`] never opens or writes to any `/dev/hidraw*` node.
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
//!
//! ## Module Map
//! - `protocol`: Wire constants, [`RgbColor`], [`RgbMode`], 65-byte [`EnePacket`], and plan types.
//! - `effects`: Pure packet builders, brightness scaling, 16-bit LED mask, 20-LED direct chunking,
//!   and dry-run planning.
//! - `controller`: [`EneArgbController`] over [`crate::hidraw::HidTransport`].

mod controller;
mod effects;
mod protocol;

#[cfg(test)]
mod tests;

pub use self::controller::EneArgbController;
pub use self::effects::{
    build_commit_packet, build_config_table_query_packet, build_direct_packets,
    build_effect_color_packet, build_effect_packet, build_firmware_query_packet,
    build_set_mode_packets, effect_led_mask, plan_set_mode_dry_run,
};
pub use self::protocol::{
    ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC, ENE_CMD_DIRECT, ENE_CMD_QUERY_CONFIG,
    ENE_CMD_QUERY_FIRMWARE, ENE_CMD_SET_EFFECT, ENE_CMD_SET_EFFECT_COLOR, ENE_DIRECT_APPLY_FLAG,
    ENE_DIRECT_OVERFLOW_FLAG, ENE_LEDS_PER_DIRECT_PACKET, ENE_MAX_EFFECT_LEDS, ENE_MS_ARGB_PID,
    ENE_PACKET_LEN, ENE_PAYLOAD_LEN, ENE_REPORT_ID, ENE_USAGE, ENE_USAGE_PAGE, ENE_VID,
    EneArgbPlan, EnePacket, EnePacketSummary, RgbColor, RgbMode,
};
