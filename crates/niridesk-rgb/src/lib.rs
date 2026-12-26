//! `niridesk-rgb` — Zero-daemon pure-Rust Linux `hidraw` ARGB & Razer HyperSpeed controller.
//!
//! Designed both as a standalone CLI binary and as a clean embeddable Rust library for
//! `niridesk-studio` and `niridesk-design`:
//! - Direct Linux `hidraw` FFI (`libc::ioctl` + `std::fs`) — zero C++, Qt, `libusb`, or daemons.
//! - 100% read-only `/sys/class/hidraw` device discovery, USB HID 1.11 report descriptor decoding,
//!   and POSIX ACL (`uaccess`) permission inspection.
//! - **Driver 1**: ENE Technology, Inc. MS-ARGB (`0cf2:7750`, Report ID `0xEC`, 65-byte packets,
//!   static/breath/off/direct + `niridesk-design` active preset theme sync).
//! - **Driver 2**: Razer DeathAdder V3 HyperSpeed (`1532:00c5` wireless / `1532:00c4` wired,
//!   90-byte Feature Report protocol with XOR CRC-8 and busy `0x01` retry handling: battery,
//!   charging, DPI X/Y, DPI stages, polling rate, idle sleep timeout, and low-power threshold).

pub mod cli;
pub mod descriptor;
pub mod ene_argb;
pub mod error;
pub mod hidraw;
pub mod probe;
pub mod razer;
pub mod sanitize;
pub mod theme_sync;

#[cfg(test)]
mod tests;

pub use cli::{
    CliCommand, DesktopModeOutput, MouseWriteOutput, SelfTestCheck, SelfTestReport,
    ThemeSyncOutput, execute_cli, parse_cli, run_self_test,
};
pub use descriptor::{
    HidCollection, HidReportKind, HidReportSummary, ParsedReportDescriptor,
    parse_report_descriptor, usage_page_name,
};
pub use ene_argb::{
    ENE_MS_ARGB_PID, ENE_PACKET_LEN, ENE_PAYLOAD_LEN, ENE_REPORT_ID, ENE_USAGE, ENE_USAGE_PAGE,
    ENE_VID, EneArgbController, EneArgbPlan, EnePacket, EnePacketSummary, RgbColor, RgbMode,
    build_commit_packet, build_config_table_query_packet, build_direct_packets,
    build_effect_color_packet, build_effect_packet, build_firmware_query_packet,
    build_set_mode_packets, effect_led_mask, plan_set_mode_dry_run,
};
pub use error::RgbError;
pub use hidraw::{
    HIDIOCGRAWINFO, HIDIOCGRDESC, HIDIOCGRDESCSIZE, HIDRAW_MAX_FEATURE_REPORT_LEN, HidTransferKind,
    HidTransport, HidrawDevice, HidrawIoctlInfo, MockHidTransport, RecordedPacket,
    format_hex_bytes, hidiocgfeature, hidiocsfeature,
};
pub use probe::{
    AccessStatus, DevicePermissions, HidrawDeviceInfo, KnownDriver, MAXSUN_COMPANION_PID,
    MAXSUN_COMPANION_VID, classify_device, find_ene_ms_argb_device, find_razer_control_device,
    parse_hid_id, probe_hidraw_devices, probe_hidraw_devices_from,
};
pub use razer::{
    BatteryStatus, DpiPair, DpiStages, LowBatteryThreshold, MouseStatus, PollingRate,
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_HIDRAW_BUF_LEN,
    RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS, RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS, RAZER_REPORT_LEN,
    RAZER_TX_ID_DA_V3_HS, RAZER_VARSTORE, RAZER_VID, RazerMouseController, RazerReport,
    RazerReportPreview, RazerStatus, cmd_get_battery_level, cmd_get_charging_status, cmd_get_dpi,
    cmd_get_dpi_stages, cmd_get_idle_time, cmd_get_low_battery_threshold, cmd_get_polling_rate,
    cmd_set_dpi, cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold,
    cmd_set_polling_rate, parse_battery_level, parse_charging_status, parse_dpi, parse_dpi_stages,
    parse_idle_time, parse_low_battery_threshold, parse_polling_rate,
};
pub use sanitize::is_bidi_or_invisible_format;
pub use theme_sync::{
    DesktopLightingMode, DesktopModeLightingPreset, ThemeRgbColors,
    default_appearance_state_path, load_active_theme_colors, load_theme_colors_from_path,
    resolve_dynamic_theme_colors, resolve_theme_colors,
};
