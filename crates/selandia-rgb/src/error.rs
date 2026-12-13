//! Error types for `selandia-rgb`.

use std::path::PathBuf;

use thiserror::Error;

/// Unified error type for HID transport, device discovery, protocol framing, and CLI operations.
#[derive(Debug, Error)]
pub enum RgbError {
    #[error("invalid hex color '{0}' (expected #RRGGBB or RRGGBB)")]
    InvalidColor(String),

    #[error("parameter '{name}' value {value} is out of range ({min}..={max})")]
    OutOfRange {
        name: &'static str,
        value: u64,
        min: u64,
        max: u64,
    },

    #[error("unsupported polling rate {0} Hz (supported: 125, 500, 1000)")]
    UnsupportedPollingRate(u16),

    #[error("invalid DPI stages configuration: {0}")]
    InvalidDpiStages(String),

    #[error("HID device not found: {0}")]
    DeviceNotFound(String),

    #[error(
        "permission denied accessing '{path}' (root-only node — install a udev uaccess rule or run with elevated permissions)"
    )]
    PermissionDenied { path: PathBuf },

    #[error("HID I/O error on '{path}': {source}")]
    HidIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("HID ioctl '{op}' failed on '{path}': {source}")]
    Ioctl {
        op: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("HID read timed out after {timeout_ms} ms")]
    Timeout { timeout_ms: i32 },

    #[error("short HID transfer: expected {expected} bytes, got {actual}")]
    ShortTransfer { expected: usize, actual: usize },

    #[error("Razer response CRC mismatch: expected 0x{expected:02x}, got 0x{actual:02x}")]
    RazerCrcMismatch { expected: u8, actual: u8 },

    #[error("Razer device remained busy (status 0x01) after {attempts} attempts")]
    RazerBusy { attempts: u8 },

    #[error("Razer command 0x{class:02x}/0x{id:02x} failed with device status {status}")]
    RazerCommandError {
        class: u8,
        id: u8,
        status: &'static str,
    },

    #[error("malformed Razer response payload: {0}")]
    RazerMalformedResponse(String),

    #[error("invalid HID report descriptor: {0}")]
    InvalidDescriptor(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("CLI usage error: {0}")]
    Cli(String),
}
