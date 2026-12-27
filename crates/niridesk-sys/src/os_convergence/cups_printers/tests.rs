//! Unit and mock Unix-socket tests for `cups_printers`.
//!
//! - **What this file owns**: Offline verification of printer-name validation, IPP 2.0 binary
//!   encoding/parsing, printer/job extraction, and bounded async Unix-socket transport/controls.
//! - **Explicitly does NOT own**: Live host CUPS daemon integration tests.
//! - **Safety invariants**: Mock sockets live in isolated per-test temp directories cleaned on drop.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use crate::system_ops::SystemOpsError;

use super::codec::{TAG_JOB_ATTRS, TAG_PRINTER_ATTRS};
use super::extract::{extract_jobs, extract_printers};
use super::*;

struct TempSockGuard {
    dir: PathBuf,
    sock: PathBuf,
}

impl TempSockGuard {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "nd-cups-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp sock dir");
        let sock = dir.join("s");
        Self { dir, sock }
    }
}

impl Drop for TempSockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn push_attr(out: &mut Vec<u8>, tag: u8, name: &str, val: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(val.len() as u16).to_be_bytes());
    out.extend_from_slice(val);
}

fn start_ipp_response(status: u16, req_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(&[2, 0]);
    out.extend_from_slice(&status.to_be_bytes());
    out.extend_from_slice(&req_id.to_be_bytes());
    out
}

async fn read_one_ipp_request(stream: &mut UnixStream) -> (String, u16, u32) {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 512];
    let sep = loop {
        let n = stream.read(&mut chunk).await.expect("mock read");
        assert!(n > 0, "unexpected EOF before HTTP header end");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..sep]).into_owned();
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("")
        .to_string();
    let content_len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    let body_start = sep + 4;
    while buf.len() < body_start + content_len {
        let n = stream.read(&mut chunk).await.expect("mock body read");
        assert!(n > 0, "unexpected EOF before IPP body end");
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = &buf[body_start..body_start + content_len];
    assert!(body.len() >= 8, "IPP request header too short");
    let op_id = u16::from_be_bytes([body[2], body[3]]);
    let req_id = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
    (path, op_id, req_id)
}

async fn write_http_ipp(stream: &mut UnixStream, ipp_body: &[u8]) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ipp_body.len()
    );
    stream
        .write_all(header.as_bytes())
        .await
        .expect("mock write header");
    stream.write_all(ipp_body).await.expect("mock write body");
}

#[test]
fn validate_cups_printer_name_boundaries() {
    assert_eq!(
        validate_cups_printer_name("  Office_Laser.2-A ").unwrap(),
        "Office_Laser.2-A"
    );
    assert_eq!(
        validate_cups_printer_name(&"A".repeat(127)).unwrap().len(),
        127
    );

    assert!(validate_cups_printer_name("").is_err());
    assert!(validate_cups_printer_name("   ").is_err());
    assert!(validate_cups_printer_name("-leading-dash").is_err());
    assert!(validate_cups_printer_name("../bad").is_err());
    assert!(validate_cups_printer_name("space name").is_err());
    assert!(validate_cups_printer_name(&"A".repeat(128)).is_err());
}

#[test]
fn encode_and_parse_ipp_roundtrip_and_truncation_errors() {
    let req = encode_ipp_request(
        0x4002,
        77,
        &[IppAttr {
            tag: 0x44,
            name: "requested-attributes".into(),
            value: b"all".to_vec(),
        }],
    );
    assert_eq!(&req[..2], &[2, 0]);
    assert_eq!(u16::from_be_bytes([req[2], req[3]]), 0x4002);
    assert_eq!(u32::from_be_bytes([req[4], req[5], req[6], req[7]]), 77);
    assert_eq!(req.last().copied(), Some(0x03));

    // Additional attribute values encode an empty name and inherit the previous attribute name.
    let mut multi = start_ipp_response(0, 9);
    multi.push(TAG_PRINTER_ATTRS);
    push_attr(&mut multi, 0x42, "printer-name", b"Alpha");
    push_attr(&mut multi, 0x41, "printer-info", b"First");
    push_attr(&mut multi, 0x41, "", b"Second");
    multi.push(0x03);
    let parsed = parse_ipp_response(&multi).expect("valid multi-value response");
    assert_eq!(parsed.status_code, 0);
    assert_eq!(parsed.request_id, 9);
    assert_eq!(
        parsed.groups[0].1.get("printer-info"),
        Some(&vec![b"First".to_vec(), b"Second".to_vec()])
    );

    assert!(parse_ipp_response(&[2, 0, 0, 0]).is_err());
    assert!(parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0, 1, TAG_PRINTER_ATTRS, 0x41, 0]).is_err());
    assert!(
        parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0, 1, TAG_PRINTER_ATTRS, 0x41, 0, 4, b'a']).is_err()
    );
    assert!(
        parse_ipp_response(&[
            2, 0, 0, 0, 0, 0, 0, 1, TAG_PRINTER_ATTRS, 0x41, 0, 1, b'a', 0, 5, b'x'
        ])
        .is_err()
    );
}

#[test]
fn extract_printers_and_jobs_sort_clamp_and_skip_incomplete() {
    let mut raw = start_ipp_response(0, 5);
    raw.push(TAG_PRINTER_ATTRS);
    push_attr(&mut raw, 0x42, "printer-name", b"Zebra");
    push_attr(&mut raw, 0x23, "printer-state", &4_u32.to_be_bytes());
    push_attr(&mut raw, 0x22, "printer-is-accepting-jobs", &[0]);
    push_attr(&mut raw, 0x21, "marker-levels", &101_u32.to_be_bytes());

    raw.push(TAG_PRINTER_ATTRS);
    push_attr(&mut raw, 0x42, "printer-name", b"Beta");
    push_attr(&mut raw, 0x23, "printer-state", &3_u32.to_be_bytes());
    push_attr(&mut raw, 0x21, "marker-levels", &80_u32.to_be_bytes());

    raw.push(TAG_PRINTER_ATTRS);
    push_attr(&mut raw, 0x42, "printer-name", b"");
    push_attr(&mut raw, 0x23, "printer-state", &3_u32.to_be_bytes());

    raw.push(TAG_JOB_ATTRS);
    push_attr(&mut raw, 0x21, "job-id", &12_u32.to_be_bytes());
    push_attr(
        &mut raw,
        0x45,
        "job-printer-uri",
        b"ipp://localhost/printers/Beta",
    );
    push_attr(&mut raw, 0x42, "job-name", b"Invoice.pdf");
    push_attr(&mut raw, 0x23, "job-state", &5_u32.to_be_bytes());

    raw.push(TAG_JOB_ATTRS);
    push_attr(&mut raw, 0x42, "job-name", b"missing-id");
    raw.push(0x03);

    let resp = parse_ipp_response(&raw).expect("valid synthetic response");

    let printers = extract_printers(&resp, "Zebra");
    assert_eq!(printers.len(), 2);
    assert_eq!(printers[0].name, "Zebra");
    assert!(printers[0].is_default);
    assert_eq!(printers[0].state, PrinterState::Processing);
    assert!(!printers[0].accepting_jobs);
    assert_eq!(printers[0].marker_level_pct, None);

    assert_eq!(printers[1].name, "Beta");
    assert!(!printers[1].is_default);
    assert_eq!(printers[1].state, PrinterState::Idle);
    assert!(printers[1].accepting_jobs);
    assert_eq!(printers[1].marker_level_pct, Some(80));

    let jobs = extract_jobs(&resp);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, 12);
    assert_eq!(jobs[0].printer_name, "Beta");
    assert_eq!(jobs[0].title, "Invoice.pdf");
    assert_eq!(jobs[0].state, "processing");
}

#[tokio::test]
async fn mock_unix_socket_probe_and_controls() {
    let guard = TempSockGuard::new("mock");
    let listener = UnixListener::bind(&guard.sock).expect("bind mock cups socket");

    let server = tokio::spawn(async move {
        // 1. CUPS-Get-Default, 2. CUPS-Get-Printers, 3. Get-Jobs
        for expected_op in [0x4001_u16, 0x4002, 0x000A] {
            let (mut s, _) = listener.accept().await.expect("accept probe");
            let (path, op_id, req_id) = read_one_ipp_request(&mut s).await;
            assert_eq!(path, "/");
            assert_eq!(op_id, expected_op);
            let mut body = start_ipp_response(0, req_id);
            match op_id {
                0x4001 => {
                    body.push(TAG_PRINTER_ATTRS);
                    push_attr(&mut body, 0x42, "printer-name", b"Studio");
                }
                0x4002 => {
                    body.push(TAG_PRINTER_ATTRS);
                    push_attr(&mut body, 0x42, "printer-name", b"Studio");
                    push_attr(&mut body, 0x23, "printer-state", &3_u32.to_be_bytes());
                    push_attr(&mut body, 0x21, "marker-levels", &64_u32.to_be_bytes());
                }
                _ => {
                    body.push(TAG_JOB_ATTRS);
                    push_attr(&mut body, 0x21, "job-id", &42_u32.to_be_bytes());
                    push_attr(
                        &mut body,
                        0x45,
                        "job-printer-uri",
                        b"ipp://localhost/printers/Studio",
                    );
                    push_attr(&mut body, 0x42, "job-name", b"Spec.pdf");
                    push_attr(&mut body, 0x23, "job-state", &3_u32.to_be_bytes());
                }
            }
            body.push(0x03);
            write_http_ipp(&mut s, &body).await;
        }

        // 4. Pause OK, 5. Cancel job OK, 6. Set default returns IPP error 0x0406
        for (expected_path, expected_op, status) in [
            ("/admin/", 0x0010_u16, 0x0000_u16),
            ("/jobs/", 0x0008, 0x0000),
            ("/admin/", 0x400A, 0x0406),
        ] {
            let (mut s, _) = listener.accept().await.expect("accept control");
            let (path, op_id, req_id) = read_one_ipp_request(&mut s).await;
            assert_eq!(path, expected_path);
            assert_eq!(op_id, expected_op);
            let mut body = start_ipp_response(status, req_id);
            body.push(0x03);
            write_http_ipp(&mut s, &body).await;
        }
    });

    let snap = probe_cups_snapshot_at(&guard.sock).await;
    assert!(snap.cups_available);
    assert!(snap.error.is_none());
    assert_eq!(snap.printers.len(), 1);
    assert!(snap.printers[0].is_default);
    assert_eq!(snap.printers[0].marker_level_pct, Some(64));
    assert_eq!(snap.jobs.len(), 1);
    assert_eq!(snap.jobs[0].id, 42);

    assert!(
        cups_set_printer_paused(&guard.sock, "../bad", true)
            .await
            .is_err()
    );
    cups_set_printer_paused(&guard.sock, "Studio", true)
        .await
        .expect("pause ok");
    cups_cancel_job(&guard.sock, 42).await.expect("cancel ok");
    let err = cups_set_default_printer(&guard.sock, "Studio")
        .await
        .expect_err("IPP 0x0406 should error");
    assert!(matches!(err, SystemOpsError::CommandFailed(_)));

    server.await.expect("mock server task");
}

#[test]
fn ipp_codec_hardening_and_bidi_sanitization() {
    assert!(parse_ipp_response(&[3, 0, 0, 0, 0, 0, 0, 1, 0x03]).is_err());
    assert!(parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0, 1, 0x00, 0x03]).is_err());

    let mut oversized = start_ipp_response(0, 1);
    oversized.resize(128 * 1024 + 1, 0x03);
    assert!(parse_ipp_response(&oversized).is_err());

    let mut too_many_groups = start_ipp_response(0, 1);
    too_many_groups.resize(too_many_groups.len() + 513, TAG_PRINTER_ATTRS);
    too_many_groups.push(0x03);
    assert!(parse_ipp_response(&too_many_groups).is_err());

    let mut long_name = start_ipp_response(0, 1);
    long_name.push(TAG_PRINTER_ATTRS);
    long_name.push(0x41);
    long_name.extend_from_slice(&256_u16.to_be_bytes());
    long_name.resize(long_name.len() + 256, b'a');
    long_name.extend_from_slice(&0_u16.to_be_bytes());
    long_name.push(0x03);
    assert!(parse_ipp_response(&long_name).is_err());

    // Oversized outbound attribute (> u16::MAX) is skipped instead of corrupting the frame.
    let req = encode_ipp_request(
        0x4002,
        7,
        &[
            IppAttr {
                tag: 0x41,
                name: "too-big".into(),
                value: vec![b'x'; 70_000],
            },
            IppAttr {
                tag: 0x44,
                name: "requested-attributes".into(),
                value: b"all".to_vec(),
            },
        ],
    );
    let parsed_req = parse_ipp_response(&req).expect("frame stays valid after skipping oversize attr");
    assert_eq!(
        parsed_req.groups[0].1.get("requested-attributes"),
        Some(&vec![b"all".to_vec()])
    );
    assert!(!parsed_req.groups[0].1.contains_key("too-big"));

    // Canonical 17-char Bidi and control chars are stripped from extracted display fields.
    let mut raw = start_ipp_response(0, 8);
    raw.push(TAG_PRINTER_ATTRS);
    push_attr(&mut raw, 0x42, "printer-name", b"Office");
    push_attr(
        &mut raw,
        0x41,
        "printer-info",
        "\u{202E}Evil\t\nPrinter\x07\u{200B}\u{061C}".as_bytes(),
    );
    raw.push(TAG_JOB_ATTRS);
    push_attr(&mut raw, 0x21, "job-id", &9_u32.to_be_bytes());
    push_attr(
        &mut raw,
        0x45,
        "job-printer-uri",
        b"ipp://localhost/printers/Office",
    );
    push_attr(
        &mut raw,
        0x42,
        "job-name",
        "\u{FEFF}Doc\r\n\u{2066}Title\u{2060}".as_bytes(),
    );
    raw.push(0x03);
    let resp = parse_ipp_response(&raw).expect("valid response");
    let printers = extract_printers(&resp, "Office");
    assert_eq!(printers[0].info, "Evil Printer");
    let jobs = extract_jobs(&resp);
    assert_eq!(jobs[0].title, "Doc Title");
}

#[tokio::test]
async fn mock_unix_socket_rejects_http_error_oversize_and_zero_job_id() {
    let guard = TempSockGuard::new("hardening");
    assert!(matches!(
        cups_cancel_job(&guard.sock, 0).await,
        Err(SystemOpsError::Validation(_))
    ));

    let listener = UnixListener::bind(&guard.sock).expect("bind mock cups socket");
    let server = tokio::spawn(async move {
        let (mut s1, _) = listener.accept().await.expect("accept 403");
        let _ = read_one_ipp_request(&mut s1).await;
        let _ = s1
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        let _ = s1.shutdown().await;
        drop(s1);

        let (mut s2, _) = listener.accept().await.expect("accept oversize");
        let _ = read_one_ipp_request(&mut s2).await;
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            128 * 1024 + 64
        );
        let _ = s2.write_all(hdr.as_bytes()).await;
        let _ = s2.write_all(&vec![0x03_u8; 128 * 1024 + 64]).await;
        let _ = s2.shutdown().await;
        drop(s2);
    });

    let err_403 = cups_set_default_printer(&guard.sock, "Studio")
        .await
        .expect_err("HTTP 403 should fail");
    assert!(format!("{err_403}").contains("403"));

    let err_big = cups_set_default_printer(&guard.sock, "Studio")
        .await
        .expect_err("oversize HTTP response should fail");
    assert!(format!("{err_big}").contains("128 KiB"));

    server.await.expect("mock hardening server");
}

#[test]
fn validate_cups_printer_name_rejects_unicode_bidi_and_control_chars() {
    for bad in [
        "printer\u{202E}1",
        "printer\u{200B}1",
        "printer\t1",
        "printer\n1",
        "printer\r1",
        "printer\x001",
        "打印机",
        "a/b",
        "a\\b",
        "a:b",
        "a#b",
        "a?b",
        "a@b",
    ] {
        assert!(
            validate_cups_printer_name(bad).is_err(),
            "expected invalid printer name for {bad:?}"
        );
    }
    // NOTE: prod `validate_cups_printer_name` currently allows leading '.' (e.g. ".hidden").
    assert!(validate_cups_printer_name(".hidden").is_ok());
    assert_eq!(validate_cups_printer_name("a").unwrap(), "a");
    assert_eq!(validate_cups_printer_name("0_9.a-Z").unwrap(), "0_9.a-Z");
}

#[test]
fn extract_printers_and_jobs_cover_state_marker_and_unicode_edges() {
    let mut raw = start_ipp_response(0, 11);
    raw.push(TAG_PRINTER_ATTRS);
    push_attr(&mut raw, 0x42, "printer-name", b"StoppedP");
    push_attr(&mut raw, 0x23, "printer-state", &5_u32.to_be_bytes());
    push_attr(&mut raw, 0x21, "marker-levels", &0_u32.to_be_bytes());
    push_attr(
        &mut raw,
        0x41,
        "printer-info",
        "办公室 \u{202E}激光\x07\u{200B}".as_bytes(),
    );

    raw.push(TAG_PRINTER_ATTRS);
    push_attr(&mut raw, 0x42, "printer-name", b"FullP");
    push_attr(&mut raw, 0x23, "printer-state", &99_u32.to_be_bytes());
    push_attr(&mut raw, 0x21, "marker-levels", &100_u32.to_be_bytes());

    raw.push(TAG_JOB_ATTRS);
    push_attr(&mut raw, 0x21, "job-id", &77_u32.to_be_bytes());
    push_attr(&mut raw, 0x45, "job-printer-uri", b"ipp://localhost/FullP");
    push_attr(&mut raw, 0x42, "job-name", "报告\u{2066}.pdf\u{2069}".as_bytes());
    push_attr(&mut raw, 0x23, "job-state", &4_u32.to_be_bytes());
    raw.push(0x03);

    let resp = parse_ipp_response(&raw).expect("valid edge-case response");
    let printers = extract_printers(&resp, "");
    assert_eq!(printers.len(), 2);

    let stopped = printers.iter().find(|p| p.name == "StoppedP").unwrap();
    assert_eq!(stopped.state, PrinterState::Stopped);
    assert_eq!(stopped.marker_level_pct, Some(0));
    assert_eq!(stopped.info, "办公室 激光");

    let full = printers.iter().find(|p| p.name == "FullP").unwrap();
    assert_eq!(full.marker_level_pct, Some(100));

    let jobs = extract_jobs(&resp);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, 77);
    assert_eq!(jobs[0].title, "报告.pdf");
    assert_eq!(jobs[0].state, "held");
}

#[test]
fn parse_ipp_response_rejects_empty_and_unterminated_frames() {
    assert!(parse_ipp_response(&[]).is_err());
    assert!(parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0]).is_err());
    assert!(parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0, 1]).is_err());
    // NOTE: prod `parse_ipp_response` currently accepts a group tag without a trailing 0x03 end tag.
    assert!(parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0, 1, TAG_PRINTER_ATTRS]).is_ok());
    let empty_ok = parse_ipp_response(&[2, 0, 0, 0, 0, 0, 0, 1, 0x03]).expect("minimal valid");
    assert!(empty_ok.groups.is_empty());
}
