//! Standard 90-byte Razer HID Feature Report protocol constants, framing, CRC-8, and parameter
//! validation types for DeathAdder V3 HyperSpeed (`1532:00c5` / `1532:00c4`).
//!
//! ```text
//! Offset | Len | Field
//! -------+-----+--------------------------------------------------------------
//!   0    |  1  | status (0x00=New, 0x01=Busy, 0x02=OK, 0x03=Fail, 0x04=Timeout, 0x05=Unsupported)
//!   1    |  1  | transaction_id (0x1F for DeathAdder V3 HyperSpeed)
//!  2..4  |  2  | remaining_packets (big-endian u16, 0x0000)
//!   4    |  1  | protocol_type (0x00)
//!   5    |  1  | data_size (0..=80)
//!   6    |  1  | command_class (0x00=Misc/Polling, 0x04=DPI, 0x07=Power/Battery)
//!   7    |  1  | command_id (bit 7 = 1 for read/get, 0 for write/set)
//!  8..88 | 80  | arguments
//!  88    |  1  | crc (XOR of bytes 2..88)
//!  89    |  1  | reserved (0x00)
//! ```
//!
//! Over Linux `hidraw` `HIDIOCSFEATURE`/`HIDIOCGFEATURE` for unnumbered reports (`Report ID 0x00`),
//! the kernel expects a 91-byte buffer: `[0x00, ...90-byte RazerReport]`.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::RgbError;
use crate::hidraw::format_hex_bytes;

/// USB Vendor ID for Razer Inc.
pub const RAZER_VID: u16 = 0x1532;
/// USB Product ID for Razer DeathAdder V3 HyperSpeed (Wireless dongle).
pub const RAZER_DA_V3_HYPERSPEED_WIRELESS_PID: u16 = 0x00C5;
/// USB Product ID for Razer DeathAdder V3 HyperSpeed (Wired USB).
pub const RAZER_DA_V3_HYPERSPEED_WIRED_PID: u16 = 0x00C4;

/// Exact Razer HID Feature Report payload length (bytes).
pub const RAZER_REPORT_LEN: usize = 90;
/// Linux `hidraw` ioctl buffer length (`1 byte Report ID 0x00 + 90-byte RazerReport`).
pub const RAZER_HIDRAW_BUF_LEN: usize = 91;
/// Arguments array capacity inside a 90-byte Razer report.
pub const RAZER_ARGS_LEN: usize = 80;

/// Transaction ID used by Razer DeathAdder V3 HyperSpeed (`0x1F`).
pub const RAZER_TX_ID_DA_V3_HS: u8 = 0x1F;
/// Protocol type field (always `0x00`).
pub const RAZER_PROTOCOL_TYPE: u8 = 0x00;

/// Volatile (RAM-only) storage selector.
pub const RAZER_NOSTORE: u8 = 0x00;
/// Persistent onboard flash storage selector (`VARSTORE`).
pub const RAZER_VARSTORE: u8 = 0x01;

/// Valid DPI bounds for Razer DeathAdder V3 HyperSpeed (`100..=26000`).
pub const RAZER_MIN_DPI: u16 = 100;
pub const RAZER_MAX_DPI: u16 = 26_000;
/// Maximum onboard DPI stages supported by the 38-byte `0x04/0x06` payload.
pub const RAZER_MAX_DPI_STAGES: usize = 5;

/// Valid wireless idle sleep timeout bounds in seconds (`60..=900`).
pub const RAZER_MIN_IDLE_SECS: u16 = 60;
pub const RAZER_MAX_IDLE_SECS: u16 = 900;

/// Valid low-battery alert threshold raw bytes (`0x0C` ~= 5% .. `0x3F` ~= 25%).
pub const RAZER_MIN_LOW_BATT_RAW: u8 = 0x0C;
pub const RAZER_MAX_LOW_BATT_RAW: u8 = 0x3F;
pub const RAZER_MIN_LOW_BATT_PCT: u8 = 5;
pub const RAZER_MAX_LOW_BATT_PCT: u8 = 25;

/// Command classes & command IDs (verified from OpenRazer `razerchromacommon.c`).
pub const RAZER_CLASS_MISC: u8 = 0x00;
pub const RAZER_CMD_SET_POLLING_RATE: u8 = 0x05;
pub const RAZER_CMD_GET_POLLING_RATE: u8 = 0x85;

pub const RAZER_CLASS_DPI: u8 = 0x04;
pub const RAZER_CMD_SET_DPI_XY: u8 = 0x05;
pub const RAZER_CMD_GET_DPI_XY: u8 = 0x85;
pub const RAZER_CMD_SET_DPI_STAGES: u8 = 0x06;
pub const RAZER_CMD_GET_DPI_STAGES: u8 = 0x86;

pub const RAZER_CLASS_POWER: u8 = 0x07;
pub const RAZER_CMD_SET_LOW_BATTERY_THRESHOLD: u8 = 0x01;
pub const RAZER_CMD_GET_LOW_BATTERY_THRESHOLD: u8 = 0x81;
pub const RAZER_CMD_SET_IDLE_TIME: u8 = 0x03;
pub const RAZER_CMD_GET_IDLE_TIME: u8 = 0x83;
pub const RAZER_CMD_GET_BATTERY_LEVEL: u8 = 0x80;
pub const RAZER_CMD_GET_CHARGING_STATUS: u8 = 0x84;

/// Default wait between `HIDIOCSFEATURE` and `HIDIOCGFEATURE` (`RAZER_NEW_MOUSE_RECEIVER_WAIT_US`).
pub const RAZER_DEFAULT_WAIT: Duration = Duration::from_micros(31_000);
/// Default wait before retrying when device returns `status == 0x01` (Busy).
pub const RAZER_DEFAULT_BUSY_RETRY_WAIT: Duration = Duration::from_millis(20);
/// Default maximum retries when device replies with `status == 0x01` (Busy).
pub const RAZER_DEFAULT_MAX_BUSY_RETRIES: u8 = 5;

/// Razer HID Feature Report status byte (`byte 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RazerStatus {
    NewCommand,
    Busy,
    Successful,
    Failure,
    Timeout,
    NotSupported,
    Unknown(u8),
}

impl RazerStatus {
    pub const fn from_byte(b: u8) -> Self {
        match b {
            0x00 => Self::NewCommand,
            0x01 => Self::Busy,
            0x02 => Self::Successful,
            0x03 => Self::Failure,
            0x04 => Self::Timeout,
            0x05 => Self::NotSupported,
            other => Self::Unknown(other),
        }
    }

    pub const fn to_byte(self) -> u8 {
        match self {
            Self::NewCommand => 0x00,
            Self::Busy => 0x01,
            Self::Successful => 0x02,
            Self::Failure => 0x03,
            Self::Timeout => 0x04,
            Self::NotSupported => 0x05,
            Self::Unknown(v) => v,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NewCommand => "new_command",
            Self::Busy => "busy",
            Self::Successful => "successful",
            Self::Failure => "failure",
            Self::Timeout => "timeout",
            Self::NotSupported => "not_supported",
            Self::Unknown(_) => "unknown",
        }
    }
}

/// Standard 90-byte Razer HID Feature Report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RazerReport {
    pub status: u8,
    pub transaction_id: u8,
    pub remaining_packets: u16,
    pub protocol_type: u8,
    pub data_size: u8,
    pub command_class: u8,
    pub command_id: u8,
    pub arguments: [u8; RAZER_ARGS_LEN],
    pub crc: u8,
    pub reserved: u8,
}

impl RazerReport {
    /// Construct a new outbound command report with `status = 0x00`, `protocol_type = 0x00`,
    /// and `transaction_id = 0x1F` (or custom `tx_id`).
    pub fn new(tx_id: u8, command_class: u8, command_id: u8, data_size: u8) -> Self {
        let mut report = Self {
            status: RazerStatus::NewCommand.to_byte(),
            transaction_id: tx_id,
            remaining_packets: 0,
            protocol_type: RAZER_PROTOCOL_TYPE,
            data_size: data_size.min(RAZER_ARGS_LEN as u8),
            command_class,
            command_id,
            arguments: [0u8; RAZER_ARGS_LEN],
            crc: 0,
            reserved: 0,
        };
        report.crc = report.compute_crc();
        report
    }

    /// Compute the Razer XOR CRC-8 over bytes `2..88` (big-endian `remaining_packets` through `arguments[79]`).
    pub fn compute_crc(&self) -> u8 {
        let rem = self.remaining_packets.to_be_bytes();
        let mut crc = rem[0]
            ^ rem[1]
            ^ self.protocol_type
            ^ self.data_size
            ^ self.command_class
            ^ self.command_id;
        for &b in &self.arguments {
            crc ^= b;
        }
        crc
    }

    /// Recompute and store `self.crc`, returning the updated CRC byte.
    pub fn finalize_crc(&mut self) -> u8 {
        self.crc = self.compute_crc();
        self.reserved = 0x00;
        self.crc
    }

    /// Verify that `self.crc` matches the XOR checksum of bytes `2..88`.
    pub fn verify_crc(&self) -> bool {
        self.crc == self.compute_crc()
    }

    /// Decode `status` byte as [`RazerStatus`].
    pub const fn status_enum(&self) -> RazerStatus {
        RazerStatus::from_byte(self.status)
    }

    /// Serialize into the exact 90-byte wire report (automatically computing CRC at byte 88).
    pub fn to_bytes(&self) -> [u8; RAZER_REPORT_LEN] {
        let mut out = [0u8; RAZER_REPORT_LEN];
        let rem = self.remaining_packets.to_be_bytes();
        out[0] = self.status;
        out[1] = self.transaction_id;
        out[2] = rem[0];
        out[3] = rem[1];
        out[4] = self.protocol_type;
        out[5] = self.data_size;
        out[6] = self.command_class;
        out[7] = self.command_id;
        out[8..88].copy_from_slice(&self.arguments);
        out[88] = self.compute_crc();
        out[89] = 0x00;
        out
    }

    /// Serialize into the 91-byte Linux `hidraw` `HIDIOCSFEATURE` buffer (`[0x00, ...90-byte report]`).
    pub fn to_hidraw_buffer(&self) -> [u8; RAZER_HIDRAW_BUF_LEN] {
        let mut buf = [0u8; RAZER_HIDRAW_BUF_LEN];
        buf[0] = 0x00; // Unnumbered Feature Report ID
        buf[1..].copy_from_slice(&self.to_bytes());
        buf
    }

    /// Parse a raw 90-byte Razer Feature Report.
    pub fn from_bytes(raw: &[u8; RAZER_REPORT_LEN]) -> Self {
        let mut arguments = [0u8; RAZER_ARGS_LEN];
        arguments.copy_from_slice(&raw[8..88]);
        Self {
            status: raw[0],
            transaction_id: raw[1],
            remaining_packets: u16::from_be_bytes([raw[2], raw[3]]),
            protocol_type: raw[4],
            data_size: raw[5],
            command_class: raw[6],
            command_id: raw[7],
            arguments,
            crc: raw[88],
            reserved: raw[89],
        }
    }

    /// Parse from a 91-byte Linux `hidraw` `HIDIOCGFEATURE` buffer (`[report_id=0x00, ...90-byte report]`).
    pub fn from_hidraw_buffer(raw: &[u8; RAZER_HIDRAW_BUF_LEN]) -> Self {
        let mut body = [0u8; RAZER_REPORT_LEN];
        body.copy_from_slice(&raw[1..]);
        Self::from_bytes(&body)
    }

    /// Format the 90-byte report as space-separated hex.
    pub fn format_hex(&self) -> String {
        format_hex_bytes(&self.to_bytes())
    }

    /// Build a concise serializable preview for dry-run / CLI diagnostics.
    pub fn preview(&self, description: impl Into<String>) -> RazerReportPreview {
        let bytes = self.to_bytes();
        let active_args_len = usize::from(self.data_size).min(RAZER_ARGS_LEN);
        RazerReportPreview {
            description: description.into(),
            tx_id: self.transaction_id,
            command_class: self.command_class,
            command_id: self.command_id,
            data_size: self.data_size,
            crc: bytes[88],
            args_hex: format_hex_bytes(&self.arguments[..active_args_len]),
            report_hex: format_hex_bytes(&bytes),
            hidraw_buf_len: RAZER_HIDRAW_BUF_LEN,
        }
    }
}

/// Serializable preview of a 90-byte Razer Feature Report (for `--dry-run` and debugging).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RazerReportPreview {
    pub description: String,
    pub tx_id: u8,
    pub command_class: u8,
    pub command_id: u8,
    pub data_size: u8,
    pub crc: u8,
    pub args_hex: String,
    pub report_hex: String,
    pub hidraw_buf_len: usize,
}

/// Independent X/Y mouse DPI pair (`100..=26000`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DpiPair {
    pub x: u16,
    pub y: u16,
}

impl DpiPair {
    pub fn new(x: u16, y: u16) -> Result<Self, RgbError> {
        validate_dpi("dpi_x", x)?;
        validate_dpi("dpi_y", y)?;
        Ok(Self { x, y })
    }

    pub fn uniform(dpi: u16) -> Result<Self, RgbError> {
        Self::new(dpi, dpi)
    }
}

pub(super) fn validate_dpi(name: &'static str, dpi: u16) -> Result<(), RgbError> {
    if !(RAZER_MIN_DPI..=RAZER_MAX_DPI).contains(&dpi) {
        return Err(RgbError::OutOfRange {
            name,
            value: u64::from(dpi),
            min: u64::from(RAZER_MIN_DPI),
            max: u64::from(RAZER_MAX_DPI),
        });
    }
    Ok(())
}

/// Onboard DPI stages configuration (1-based `active_stage`, `1..=5` stages).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpiStages {
    pub active_stage: u8,
    pub stages: Vec<DpiPair>,
}

impl DpiStages {
    pub fn new(active_stage: u8, stages: Vec<DpiPair>) -> Result<Self, RgbError> {
        if stages.is_empty() || stages.len() > RAZER_MAX_DPI_STAGES {
            return Err(RgbError::InvalidDpiStages(format!(
                "expected 1..={RAZER_MAX_DPI_STAGES} stages, got {}",
                stages.len()
            )));
        }
        if active_stage == 0 || usize::from(active_stage) > stages.len() {
            return Err(RgbError::InvalidDpiStages(format!(
                "active_stage {active_stage} out of bounds for {} stages (1-based)",
                stages.len()
            )));
        }
        for stage in &stages {
            validate_dpi("stage.x", stage.x)?;
            validate_dpi("stage.y", stage.y)?;
        }
        Ok(Self {
            active_stage,
            stages,
        })
    }
}

/// Supported USB polling rates for Razer DeathAdder V3 HyperSpeed (`0x00/0x05` & `0x00/0x85`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PollingRate {
    Hz125,
    Hz500,
    Hz1000,
}

impl PollingRate {
    pub const fn as_hz(self) -> u16 {
        match self {
            Self::Hz125 => 125,
            Self::Hz500 => 500,
            Self::Hz1000 => 1000,
        }
    }

    /// Standard Razer polling rate argument byte (`0x01=1000Hz`, `0x02=500Hz`, `0x08=125Hz`).
    pub const fn wire_code(self) -> u8 {
        match self {
            Self::Hz1000 => 0x01,
            Self::Hz500 => 0x02,
            Self::Hz125 => 0x08,
        }
    }

    pub fn from_hz(hz: u16) -> Result<Self, RgbError> {
        match hz {
            125 => Ok(Self::Hz125),
            500 => Ok(Self::Hz500),
            1000 => Ok(Self::Hz1000),
            other => Err(RgbError::UnsupportedPollingRate(other)),
        }
    }

    pub fn from_wire_code(code: u8) -> Result<Self, RgbError> {
        match code {
            0x01 => Ok(Self::Hz1000),
            0x02 => Ok(Self::Hz500),
            0x08 => Ok(Self::Hz125),
            other => Err(RgbError::RazerMalformedResponse(format!(
                "unrecognized polling rate code 0x{other:02x}"
            ))),
        }
    }
}

/// Battery charge telemetry returned by `0x07/0x80` + `0x07/0x84`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryStatus {
    /// Raw 0..=255 sensor byte from `0x07/0x80`.
    pub raw_level: u8,
    /// Rounded percentage `0..=100`.
    pub percent: u8,
    /// True if USB charging is active (`0x07/0x84`).
    pub charging: bool,
}

/// Low-battery alert threshold (`0x07/0x01` & `0x07/0x81`, 5%..=25% <-> `0x0C..=0x3F`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LowBatteryThreshold {
    pub raw: u8,
    pub percent: u8,
}

impl LowBatteryThreshold {
    /// Construct from a percentage `5..=25`, converting to Razer's `0x0C..=0x3F` byte scale.
    pub fn from_percent(percent: u8) -> Result<Self, RgbError> {
        if !(RAZER_MIN_LOW_BATT_PCT..=RAZER_MAX_LOW_BATT_PCT).contains(&percent) {
            return Err(RgbError::OutOfRange {
                name: "low_power_percent",
                value: u64::from(percent),
                min: u64::from(RAZER_MIN_LOW_BATT_PCT),
                max: u64::from(RAZER_MAX_LOW_BATT_PCT),
            });
        }
        let raw = (((u16::from(percent) * 255) + 50) / 100) as u8;
        let clamped = raw.clamp(RAZER_MIN_LOW_BATT_RAW, RAZER_MAX_LOW_BATT_RAW);
        Ok(Self {
            raw: clamped,
            percent,
        })
    }

    /// Decode from raw device byte `0x0C..=0x3F` (or any `0..=255` reading).
    pub const fn from_raw(raw: u8) -> Self {
        let percent = ((raw as u16 * 100 + 127) / 255) as u8;
        Self { raw, percent }
    }
}

/// Aggregated live telemetry snapshot for Razer DeathAdder V3 HyperSpeed (ready for Studio UI & JSON CLI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseStatus {
    pub device_path: PathBuf,
    pub model: String,
    pub battery: BatteryStatus,
    pub dpi: DpiPair,
    pub dpi_stages: DpiStages,
    pub polling_rate_hz: u16,
    pub idle_sleep_seconds: u16,
    pub low_battery_threshold: LowBatteryThreshold,
}
