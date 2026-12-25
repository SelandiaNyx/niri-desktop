//! Hardware-independent HID transport trait and packet recording types.
//!
//! - **What this file owns**: [`HidTransport`] (and its `&mut T` blanket impl),
//!   [`HidTransferKind`], [`RecordedPacket`], and [`format_hex_bytes`].
//! - **Does NOT own**: Live Linux `/dev/hidraw*` FFI (`device`) or mock queue storage (`mock`).
//! - **Safety boundaries**: Pure safe Rust with no filesystem, ioctl, or hardware access.

use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::RgbError;

/// Kind of HID transfer recorded in dry-run or mock transports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HidTransferKind {
    OutputReport,
    InputReport,
    SetFeatureReport,
    GetFeatureReport,
}

/// A recorded HID packet (used by `--dry-run` and unit tests).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedPacket {
    pub kind: HidTransferKind,
    pub report_id: u8,
    pub len: usize,
    pub bytes_hex: String,
    #[serde(skip_serializing)]
    pub bytes: Vec<u8>,
}

impl RecordedPacket {
    pub fn new(kind: HidTransferKind, bytes: &[u8]) -> Self {
        let report_id = bytes.first().copied().unwrap_or(0);
        Self {
            kind,
            report_id,
            len: bytes.len(),
            bytes_hex: format_hex_bytes(bytes),
            bytes: bytes.to_vec(),
        }
    }
}

/// Format a byte slice as space-separated lowercase hex (`ec 35 00 ...`).
pub fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Transport trait decoupling HID protocol drivers from live `/dev/hidraw*` file descriptors.
pub trait HidTransport {
    /// Human-readable device node or virtual endpoint path.
    fn device_path(&self) -> &Path;

    /// Write a HID Output Report (first byte MUST be Report ID, or `0x00` if unnumbered).
    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError>;

    /// Read a HID Input Report with a `poll(2)` timeout in milliseconds.
    fn read_input_report(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError>;

    /// Send a HID Feature Report via `HIDIOCSFEATURE` (first byte MUST be Report ID, or `0x00` if unnumbered).
    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError>;

    /// Read a HID Feature Report via `HIDIOCGFEATURE` (`buf[0]` MUST be initialized to the Report ID).
    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize, RgbError>;
}

impl<T: HidTransport + ?Sized> HidTransport for &mut T {
    fn device_path(&self) -> &Path {
        (**self).device_path()
    }

    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        (**self).write_output_report(report)
    }

    fn read_input_report(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError> {
        (**self).read_input_report(buf, timeout_ms)
    }

    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        (**self).send_feature_report(report)
    }

    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize, RgbError> {
        (**self).get_feature_report(buf)
    }
}
