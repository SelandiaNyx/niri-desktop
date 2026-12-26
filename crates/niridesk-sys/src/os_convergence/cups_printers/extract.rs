//! Projection helpers converting raw IPP attribute groups into typed CUPS records.
//!
//! - **What this file owns**:
//!   - Primitive attribute decoders (`attr_str`, `attr_u32`, `attr_bool`).
//!   - RFC 8011 printer/job state code mappings.
//!   - [`extract_printers`] (default-first, alphabetical sort) and [`extract_jobs`].
//! - **Explicitly does NOT own**: Wire framing, socket transport, or control operations.
//! - **Safety invariants**: Malformed/missing attributes degrade safely to defaults or skip
//!   incomplete entries; out-of-range marker levels (`<0` or `>100`) map to `None`.

use crate::os_convergence::firmware_usb_trust::sanitize_single_line;

use super::codec::{TAG_JOB_ATTRS, TAG_PRINTER_ATTRS};
use super::{CupsJobInfo, CupsPrinterInfo, IppAttrMap, IppResponse, PrinterState};

fn attr_str_capped(map: &IppAttrMap, key: &str, max_chars: usize) -> String {
    map.get(key)
        .and_then(|vs| vs.first())
        .map(|b| sanitize_single_line(&String::from_utf8_lossy(b), max_chars))
        .unwrap_or_default()
}

pub(super) fn attr_str(map: &IppAttrMap, key: &str) -> String {
    attr_str_capped(map, key, 256)
}

fn attr_u32(map: &IppAttrMap, key: &str) -> Option<u32> {
    let b = map.get(key)?.first()?;
    let arr: [u8; 4] = b.as_slice().try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

fn attr_bool(map: &IppAttrMap, key: &str) -> Option<bool> {
    let b = map.get(key)?.first()?;
    Some(b.first().copied().unwrap_or(0) != 0)
}

fn parse_printer_state(code: Option<u32>) -> PrinterState {
    match code {
        Some(3) => PrinterState::Idle,
        Some(4) => PrinterState::Processing,
        Some(5) => PrinterState::Stopped,
        _ => PrinterState::Unknown,
    }
}

fn parse_job_state(code: Option<u32>) -> String {
    match code {
        Some(3) => "pending".into(),
        Some(4) => "held".into(),
        Some(5) => "processing".into(),
        Some(6) => "stopped".into(),
        Some(7) => "canceled".into(),
        Some(8) => "aborted".into(),
        Some(9) => "completed".into(),
        _ => "unknown".into(),
    }
}

pub(super) fn extract_printers(resp: &IppResponse, default_name: &str) -> Vec<CupsPrinterInfo> {
    let mut out = Vec::new();
    let default_clean = sanitize_single_line(default_name, 128);
    for (tag, map) in &resp.groups {
        if *tag != TAG_PRINTER_ATTRS {
            continue;
        }
        let name = attr_str_capped(map, "printer-name", 128);
        if name.is_empty() {
            continue;
        }
        let marker_level_pct = attr_u32(map, "marker-levels")
            .and_then(|v| i32::try_from(v).ok())
            .filter(|&v| (0..=100).contains(&v))
            .map(|v| v as u8);
        out.push(CupsPrinterInfo {
            is_default: !default_clean.is_empty() && name == default_clean,
            name,
            info: attr_str_capped(map, "printer-info", 256),
            make_model: attr_str_capped(map, "printer-make-and-model", 256),
            uri: attr_str_capped(map, "printer-uri-supported", 512),
            state: parse_printer_state(attr_u32(map, "printer-state")),
            accepting_jobs: attr_bool(map, "printer-is-accepting-jobs").unwrap_or(true),
            marker_level_pct,
        });
    }
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.name.cmp(&b.name)));
    out
}

pub(super) fn extract_jobs(resp: &IppResponse) -> Vec<CupsJobInfo> {
    let mut out = Vec::new();
    for (tag, map) in &resp.groups {
        if *tag != TAG_JOB_ATTRS {
            continue;
        }
        let Some(id) = attr_u32(map, "job-id") else {
            continue;
        };
        let uri = attr_str_capped(map, "job-printer-uri", 512);
        let printer_name = sanitize_single_line(uri.rsplit('/').next().unwrap_or(""), 128);
        out.push(CupsJobInfo {
            id,
            printer_name,
            title: attr_str_capped(map, "job-name", 256),
            state: parse_job_state(attr_u32(map, "job-state")),
        });
    }
    out
}
