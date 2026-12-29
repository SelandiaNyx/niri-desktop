//! Driver 2 — Razer DeathAdder V3 HyperSpeed (`1532:00c5` wireless / `1532:00c4` wired).
//!
//! ## Module Map
//! - `protocol`: Constants, 90-byte wire report framing, XOR CRC-8, and validated parameter types.
//! - `commands`: Pure command builders and response parsers (with strict bounds checks).
//! - `controller`: [`RazerMouseController`] over [`crate::hidraw::HidTransport`] with busy retry
//!   and echoed header matching.

mod commands;
mod controller;
mod protocol;
mod review;

pub use review::{MouseSettings, ReviewError};

#[cfg(test)]
mod tests;

pub use commands::{
    cmd_get_battery_level, cmd_get_charging_status, cmd_get_dpi, cmd_get_dpi_stages,
    cmd_get_idle_time, cmd_get_low_battery_threshold, cmd_get_polling_rate, cmd_set_dpi,
    cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold, cmd_set_polling_rate,
    parse_battery_level, parse_charging_status, parse_dpi, parse_dpi_stages, parse_idle_time,
    parse_low_battery_threshold, parse_polling_rate,
};
pub use controller::RazerMouseController;
pub use protocol::{
    BatteryStatus, DpiPair, DpiStages, LowBatteryThreshold, MouseStatus, PollingRate,
    RAZER_ARGS_LEN, RAZER_CLASS_DPI, RAZER_CLASS_MISC, RAZER_CLASS_POWER,
    RAZER_CMD_GET_BATTERY_LEVEL, RAZER_CMD_GET_CHARGING_STATUS, RAZER_CMD_GET_DPI_STAGES,
    RAZER_CMD_GET_DPI_XY, RAZER_CMD_GET_IDLE_TIME, RAZER_CMD_GET_LOW_BATTERY_THRESHOLD,
    RAZER_CMD_GET_POLLING_RATE, RAZER_CMD_SET_DPI_STAGES, RAZER_CMD_SET_DPI_XY,
    RAZER_CMD_SET_IDLE_TIME, RAZER_CMD_SET_LOW_BATTERY_THRESHOLD, RAZER_CMD_SET_POLLING_RATE,
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID,
    RAZER_DEFAULT_BUSY_RETRY_WAIT, RAZER_DEFAULT_MAX_BUSY_RETRIES, RAZER_DEFAULT_WAIT,
    RAZER_HIDRAW_BUF_LEN, RAZER_MAX_DPI, RAZER_MAX_DPI_STAGES, RAZER_MAX_IDLE_SECS,
    RAZER_MAX_LOW_BATT_PCT, RAZER_MAX_LOW_BATT_RAW, RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS,
    RAZER_MIN_LOW_BATT_PCT, RAZER_MIN_LOW_BATT_RAW, RAZER_NOSTORE, RAZER_PROTOCOL_TYPE,
    RAZER_REPORT_LEN, RAZER_TX_ID_DA_V3_HS, RAZER_VARSTORE, RAZER_VID, RazerReport,
    RazerReportPreview, RazerStatus,
};
