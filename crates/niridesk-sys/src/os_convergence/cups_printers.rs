//! Pure-Rust RFC 8010/8011 IPP 2.0 client over `/run/cups/cups.sock` (zero `lpstat`/`libcups`).
//!
//! - **What this file owns**:
//!   - Minimal IPP 2.0 binary request encoder ([`encode_ipp_request`]) and parser ([`parse_ipp_response`]).
//!   - Async Unix-socket CUPS queries (`CUPS-Get-Default`, `CUPS-Get-Printers`, `Get-Jobs`)
//!     and validated controls (pause/resume printer, cancel job, set default printer).
//! - **Explicitly does NOT own**: Printing dialogs or PPD installation.
//! - **Degradation & safety invariants**: Missing socket or stopped CUPS returns
//!   `cups_available: false` cleanly; responses are capped at `128 KiB` with `600 ms` timeout.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::system_ops::SystemOpsError;

/// Standard CUPS local Unix domain socket path.
pub const DEFAULT_CUPS_SOCKET_PATH: &str = "/run/cups/cups.sock";
const CUPS_TIMEOUT: Duration = Duration::from_millis(600);
const MAX_IPP_RESPONSE_BYTES: usize = 128 * 1024;

// IPP operation codes (RFC 8011 & CUPS extensions)
const OP_GET_JOBS: u16 = 0x000A;
const OP_CANCEL_JOB: u16 = 0x0008;
const OP_PAUSE_PRINTER: u16 = 0x0010;
const OP_RESUME_PRINTER: u16 = 0x0011;
const OP_CUPS_GET_DEFAULT: u16 = 0x4001;
const OP_CUPS_GET_PRINTERS: u16 = 0x4002;
const OP_CUPS_SET_DEFAULT: u16 = 0x400A;

// IPP delimiter & value tags
const TAG_OPERATION_ATTRS: u8 = 0x01;
const TAG_JOB_ATTRS: u8 = 0x02;
const TAG_END_OF_ATTRS: u8 = 0x03;
const TAG_PRINTER_ATTRS: u8 = 0x04;
const TAG_INTEGER: u8 = 0x21;
const TAG_BOOLEAN: u8 = 0x22;
const TAG_ENUM: u8 = 0x23;
const TAG_TEXT: u8 = 0x41;
const TAG_NAME: u8 = 0x42;
const TAG_KEYWORD: u8 = 0x44;
const TAG_URI: u8 = 0x45;
const TAG_CHARSET: u8 = 0x47;
const TAG_NAT_LANG: u8 = 0x48;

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

/// Strictly validate a CUPS printer name (`^[A-Za-z0-9_.-]{1,127}$`).
pub fn validate_cups_printer_name(name: &str) -> Result<&str, SystemOpsError> {
    let s = name.trim();
    if s.is_empty()
        || s.len() > 127
        || s.starts_with('-')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid CUPS printer name: {name:?}"
        )));
    }
    Ok(s)
}

/// Encode an IPP 2.0 binary request frame with standard charset/language preamble.
pub fn encode_ipp_request(op_id: u16, request_id: u32, attrs: &[IppAttr]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.push(2); // IPP major 2
    out.push(0); // IPP minor 0
    out.extend_from_slice(&op_id.to_be_bytes());
    out.extend_from_slice(&request_id.to_be_bytes());
    out.push(TAG_OPERATION_ATTRS);

    let preamble = [
        (TAG_CHARSET, "attributes-charset", b"utf-8".as_slice()),
        (TAG_NAT_LANG, "attributes-natural-language", b"en".as_slice()),
    ];
    for (tag, name, val) in preamble {
        out.push(tag);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(val.len() as u16).to_be_bytes());
        out.extend_from_slice(val);
    }
    for attr in attrs {
        out.push(attr.tag);
        out.extend_from_slice(&(attr.name.len() as u16).to_be_bytes());
        out.extend_from_slice(attr.name.as_bytes());
        out.extend_from_slice(&(attr.value.len() as u16).to_be_bytes());
        out.extend_from_slice(&attr.value);
    }
    out.push(TAG_END_OF_ATTRS);
    out
}

/// Parse an RFC 8010 binary IPP response frame into attribute groups.
pub fn parse_ipp_response(body: &[u8]) -> Result<IppResponse, String> {
    if body.len() < 9 {
        return Err("truncated IPP response header".into());
    }
    let status_code = u16::from_be_bytes([body[2], body[3]]);
    let request_id = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
    let mut pos = 8;
    let mut groups: Vec<IppGroup> = Vec::new();
    let mut cur_group: Option<IppGroup> = None;
    let mut last_name = String::new();

    while pos < body.len() {
        let tag = body[pos];
        pos += 1;
        if tag == TAG_END_OF_ATTRS {
            if let Some(g) = cur_group.take() {
                groups.push(g);
            }
            break;
        }
        if tag <= 0x0F {
            if let Some(g) = cur_group.take() {
                groups.push(g);
            }
            cur_group = Some((tag, HashMap::new()));
            last_name.clear();
            continue;
        }
        if body.len() < pos + 2 {
            return Err("truncated IPP attribute name length".into());
        }
        let nlen = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
        pos += 2;
        if body.len() < pos + nlen + 2 {
            return Err("truncated IPP attribute name".into());
        }
        let name = if nlen > 0 {
            let s = String::from_utf8_lossy(&body[pos..pos + nlen]).into_owned();
            last_name = s.clone();
            s
        } else {
            last_name.clone()
        };
        pos += nlen;
        let vlen = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
        pos += 2;
        if body.len() < pos + vlen {
            return Err("truncated IPP attribute value".into());
        }
        let val = body[pos..pos + vlen].to_vec();
        pos += vlen;
        if let Some((_, ref mut map)) = cur_group
            && !name.is_empty()
        {
            map.entry(name).or_default().push(val);
        }
    }
    if let Some(g) = cur_group {
        groups.push(g);
    }
    Ok(IppResponse {
        status_code,
        request_id,
        groups,
    })
}

fn attr_str(map: &HashMap<String, Vec<Vec<u8>>>, key: &str) -> String {
    map.get(key)
        .and_then(|vs| vs.first())
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

fn attr_u32(map: &HashMap<String, Vec<Vec<u8>>>, key: &str) -> Option<u32> {
    let b = map.get(key)?.first()?;
    let arr: [u8; 4] = b.as_slice().try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

fn attr_bool(map: &HashMap<String, Vec<Vec<u8>>>, key: &str) -> Option<bool> {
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

fn extract_printers(resp: &IppResponse, default_name: &str) -> Vec<CupsPrinterInfo> {
    let mut out = Vec::new();
    for (tag, map) in &resp.groups {
        if *tag != TAG_PRINTER_ATTRS {
            continue;
        }
        let name = attr_str(map, "printer-name");
        if name.is_empty() {
            continue;
        }
        let marker_level_pct = attr_u32(map, "marker-levels")
            .and_then(|v| i32::try_from(v).ok())
            .filter(|&v| (0..=100).contains(&v))
            .map(|v| v as u8);
        out.push(CupsPrinterInfo {
            is_default: !default_name.is_empty() && name == default_name,
            name,
            info: attr_str(map, "printer-info"),
            make_model: attr_str(map, "printer-make-and-model"),
            uri: attr_str(map, "printer-uri-supported"),
            state: parse_printer_state(attr_u32(map, "printer-state")),
            accepting_jobs: attr_bool(map, "printer-is-accepting-jobs").unwrap_or(true),
            marker_level_pct,
        });
    }
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.name.cmp(&b.name)));
    out
}

fn extract_jobs(resp: &IppResponse) -> Vec<CupsJobInfo> {
    let mut out = Vec::new();
    for (tag, map) in &resp.groups {
        if *tag != TAG_JOB_ATTRS {
            continue;
        }
        let Some(id) = attr_u32(map, "job-id") else {
            continue;
        };
        let uri = attr_str(map, "job-printer-uri");
        let printer_name = uri.rsplit('/').next().unwrap_or("").to_string();
        out.push(CupsJobInfo {
            id,
            printer_name,
            title: attr_str(map, "job-name"),
            state: parse_job_state(attr_u32(map, "job-state")),
        });
    }
    out
}

async fn send_ipp_http(
    sock_path: &Path,
    http_path: &str,
    ipp_body: &[u8],
) -> Result<IppResponse, String> {
    let work = async {
        let mut stream = UnixStream::connect(sock_path)
            .await
            .map_err(|e| e.to_string())?;
        let header = format!(
            "POST {http_path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            ipp_body.len()
        );
        stream
            .write_all(header.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stream.write_all(ipp_body).await.map_err(|e| e.to_string())?;

        let mut buf = Vec::with_capacity(4096);
        stream
            .take(MAX_IPP_RESPONSE_BYTES as u64)
            .read_to_end(&mut buf)
            .await
            .map_err(|e| e.to_string())?;
        let sep = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "invalid HTTP response from CUPS".to_string())?;
        parse_ipp_response(&buf[sep + 4..])
    };
    tokio::time::timeout(CUPS_TIMEOUT, work)
        .await
        .map_err(|_| "CUPS IPP request timed out".to_string())?
}

/// Probe printers, default printer, and active jobs via pure-Rust IPP 2.0 over Unix socket.
pub async fn probe_cups_snapshot_at(sock_path: &Path) -> CupsSnapshot {
    if !sock_path.exists() {
        return CupsSnapshot::default();
    }
    let def_req = encode_ipp_request(OP_CUPS_GET_DEFAULT, 1, &[]);
    let default_name = send_ipp_http(sock_path, "/", &def_req)
        .await
        .ok()
        .and_then(|r| {
            r.groups
                .iter()
                .find(|(t, _)| *t == TAG_PRINTER_ATTRS)
                .map(|(_, m)| attr_str(m, "printer-name"))
        })
        .unwrap_or_default();

    let list_req = encode_ipp_request(
        OP_CUPS_GET_PRINTERS,
        2,
        &[IppAttr {
            tag: TAG_KEYWORD,
            name: "requested-attributes".into(),
            value: b"all".to_vec(),
        }],
    );
    let printers_resp = match send_ipp_http(sock_path, "/", &list_req).await {
        Ok(r) => r,
        Err(e) => {
            return CupsSnapshot {
                cups_available: false,
                printers: Vec::new(),
                jobs: Vec::new(),
                error: Some(e),
            };
        }
    };
    let printers = extract_printers(&printers_resp, &default_name);

    let jobs_req = encode_ipp_request(
        OP_GET_JOBS,
        3,
        &[
            IppAttr {
                tag: TAG_URI,
                name: "printer-uri".into(),
                value: b"ipp://localhost/printers/".to_vec(),
            },
            IppAttr {
                tag: TAG_KEYWORD,
                name: "which-jobs".into(),
                value: b"not-completed".to_vec(),
            },
        ],
    );
    let jobs = send_ipp_http(sock_path, "/", &jobs_req)
        .await
        .map(|r| extract_jobs(&r))
        .unwrap_or_default();

    CupsSnapshot {
        cups_available: true,
        printers,
        jobs,
        error: None,
    }
}

/// Probe live host CUPS daemon at `/run/cups/cups.sock`.
pub async fn probe_cups_snapshot() -> CupsSnapshot {
    probe_cups_snapshot_at(Path::new(DEFAULT_CUPS_SOCKET_PATH)).await
}

/// Pause or resume a printer queue via IPP 2.0.
pub async fn cups_set_printer_paused(
    sock_path: &Path,
    printer_name: &str,
    pause: bool,
) -> Result<(), SystemOpsError> {
    let clean = validate_cups_printer_name(printer_name)?;
    let op = if pause { OP_PAUSE_PRINTER } else { OP_RESUME_PRINTER };
    let uri = format!("ipp://localhost/printers/{clean}");
    let req = encode_ipp_request(
        op,
        10,
        &[IppAttr {
            tag: TAG_URI,
            name: "printer-uri".into(),
            value: uri.into_bytes(),
        }],
    );
    let resp = send_ipp_http(sock_path, "/admin/", &req)
        .await
        .map_err(SystemOpsError::CommandFailed)?;
    if resp.status_code >= 0x0100 {
        return Err(SystemOpsError::CommandFailed(format!(
            "IPP printer state change failed (status=0x{:04x})",
            resp.status_code
        )));
    }
    Ok(())
}

/// Cancel a queued print job via IPP 2.0.
pub async fn cups_cancel_job(sock_path: &Path, job_id: u32) -> Result<(), SystemOpsError> {
    let uri = format!("ipp://localhost/jobs/{job_id}");
    let req = encode_ipp_request(
        OP_CANCEL_JOB,
        11,
        &[IppAttr {
            tag: TAG_URI,
            name: "job-uri".into(),
            value: uri.into_bytes(),
        }],
    );
    let resp = send_ipp_http(sock_path, "/jobs/", &req)
        .await
        .map_err(SystemOpsError::CommandFailed)?;
    if resp.status_code >= 0x0100 {
        return Err(SystemOpsError::CommandFailed(format!(
            "IPP cancel job failed (status=0x{:04x})",
            resp.status_code
        )));
    }
    Ok(())
}

/// Set the default CUPS printer destination via IPP 2.0.
pub async fn cups_set_default_printer(
    sock_path: &Path,
    printer_name: &str,
) -> Result<(), SystemOpsError> {
    let clean = validate_cups_printer_name(printer_name)?;
    let uri = format!("ipp://localhost/printers/{clean}");
    let req = encode_ipp_request(
        OP_CUPS_SET_DEFAULT,
        12,
        &[IppAttr {
            tag: TAG_URI,
            name: "printer-uri".into(),
            value: uri.into_bytes(),
        }],
    );
    let resp = send_ipp_http(sock_path, "/admin/", &req)
        .await
        .map_err(SystemOpsError::CommandFailed)?;
    if resp.status_code >= 0x0100 {
        return Err(SystemOpsError::CommandFailed(format!(
            "IPP set default failed (status=0x{:04x})",
            resp.status_code
        )));
    }
    Ok(())
}

// Keep unused IPP tag constants checked for future extensions without warnings.
const _: &[u8] = &[TAG_INTEGER, TAG_BOOLEAN, TAG_ENUM, TAG_TEXT, TAG_NAME];
