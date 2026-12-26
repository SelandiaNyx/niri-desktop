//! Bounded async HTTP/1.1-over-Unix-socket IPP 2.0 transport and CUPS operations.
//!
//! - **What this file owns**:
//!   - `send_ipp_http`: HTTP/1.1 POST transport over Unix socket (`600 ms` timeout, `128 KiB` cap).
//!   - Read probes: [`probe_cups_snapshot_at`] and [`probe_cups_snapshot`].
//!   - Validated control actions: [`cups_set_printer_paused`], [`cups_cancel_job`], and
//!     [`cups_set_default_printer`].
//! - **Explicitly does NOT own**: Binary IPP encoding/parsing (`codec.rs`), attribute extraction
//!   (`extract.rs`), or UI presentation.
//! - **Degradation & safety invariants**: Missing socket returns `CupsSnapshot::default()` with
//!   `cups_available: false`; printer names are strictly validated before opening a socket;
//!   responses are bounded by `MAX_IPP_RESPONSE_BYTES` and `CUPS_TIMEOUT`.

use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::system_ops::SystemOpsError;

use super::codec::{
    MAX_IPP_RESPONSE_BYTES, TAG_KEYWORD, TAG_PRINTER_ATTRS, TAG_URI, encode_ipp_request,
    parse_ipp_response, validate_cups_printer_name,
};
use super::extract::{attr_str, extract_jobs, extract_printers};
use super::{CupsSnapshot, DEFAULT_CUPS_SOCKET_PATH, IppAttr, IppResponse};

const CUPS_TIMEOUT: Duration = Duration::from_millis(600);
const MAX_HTTP_HEADER_BYTES: usize = 8 * 1024;

// IPP operation codes (RFC 8011 & CUPS extensions)
const OP_CANCEL_JOB: u16 = 0x0008;
const OP_GET_JOBS: u16 = 0x000A;
const OP_PAUSE_PRINTER: u16 = 0x0010;
const OP_RESUME_PRINTER: u16 = 0x0011;
const OP_CUPS_GET_DEFAULT: u16 = 0x4001;
const OP_CUPS_GET_PRINTERS: u16 = 0x4002;
const OP_CUPS_SET_DEFAULT: u16 = 0x400A;

async fn send_ipp_http(
    sock_path: &Path,
    http_path: &str,
    ipp_body: &[u8],
) -> Result<IppResponse, String> {
    if !http_path.starts_with('/') || http_path.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("invalid CUPS HTTP request path".to_string());
    }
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
            .take((MAX_IPP_RESPONSE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .await
            .map_err(|e| e.to_string())?;
        if buf.len() > MAX_IPP_RESPONSE_BYTES {
            return Err("CUPS IPP response exceeded 128 KiB limit".to_string());
        }
        let header_slice = &buf[..buf.len().min(MAX_HTTP_HEADER_BYTES)];
        let sep = header_slice
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "invalid HTTP response from CUPS".to_string())?;
        let status_end = header_slice[..sep]
            .windows(2)
            .position(|w| w == b"\r\n")
            .unwrap_or(sep);
        let status_line = std::str::from_utf8(&header_slice[..status_end])
            .map_err(|_| "invalid HTTP status line from CUPS".to_string())?;
        let mut parts = status_line.split_whitespace();
        let version = parts.next().unwrap_or("");
        let code = parts.next().unwrap_or("");
        if !version.starts_with("HTTP/1.") {
            return Err("unsupported HTTP version from CUPS".to_string());
        }
        if code != "200" {
            let safe_code = if code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()) {
                code
            } else {
                "invalid"
            };
            return Err(format!("CUPS HTTP error status {safe_code}"));
        }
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
    let op = if pause {
        OP_PAUSE_PRINTER
    } else {
        OP_RESUME_PRINTER
    };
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
    if job_id == 0 || i32::try_from(job_id).is_err() {
        return Err(SystemOpsError::Validation(format!(
            "invalid CUPS job id: {job_id}"
        )));
    }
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
