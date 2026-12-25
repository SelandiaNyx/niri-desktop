//! Pure-Rust RFC 8010/8011 IPP 2.0 client over `/run/cups/cups.sock` (zero `lpstat`/`libcups`).
//!
//! - **What this module owns**:
//!   - Shared CUPS/IPP data models and re-exports for the thin facade.
//!   - `codec`: IPP 2.0 binary request encoder ([`encode_ipp_request`]), response parser
//!     ([`parse_ipp_response`]), wire tags, and strict printer-name validation.
//!   - `extract`: typed projection from raw IPP attribute groups into printer/job structs.
//!   - `client`: bounded async HTTP/1.1-over-Unix-socket queries and validated controls.
//! - **Explicitly does NOT own**: Printing dialogs, PPD installation, or GTK UI (`cups_printers_ui.rs`).
//! - **Degradation & safety invariants**: Missing socket or stopped CUPS returns
//!   `cups_available: false` cleanly; responses are capped at `128 KiB` with `600 ms` timeout.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

mod client;
mod codec;
mod extract;
#[cfg(test)]
mod tests;

pub use client::{
    cups_cancel_job, cups_set_default_printer, cups_set_printer_paused, probe_cups_snapshot,
    probe_cups_snapshot_at,
};
pub use codec::{encode_ipp_request, parse_ipp_response, validate_cups_printer_name};

/// Standard CUPS local Unix domain socket path.
pub const DEFAULT_CUPS_SOCKET_PATH: &str = "/run/cups/cups.sock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterState {
    Idle,
    Processing,
    Stopped,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CupsPrinterInfo {
    pub name: String,
    pub info: String,
    pub make_model: String,
    pub uri: String,
    pub state: PrinterState,
    pub is_default: bool,
    pub accepting_jobs: bool,
    pub marker_level_pct: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CupsJobInfo {
    pub id: u32,
    pub printer_name: String,
    pub title: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CupsSnapshot {
    pub cups_available: bool,
    pub printers: Vec<CupsPrinterInfo>,
    pub jobs: Vec<CupsJobInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppAttr {
    pub tag: u8,
    pub name: String,
    pub value: Vec<u8>,
}

pub type IppAttrMap = HashMap<String, Vec<Vec<u8>>>;
pub type IppGroup = (u8, IppAttrMap);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppResponse {
    pub status_code: u16,
    pub request_id: u32,
    pub groups: Vec<IppGroup>,
}
