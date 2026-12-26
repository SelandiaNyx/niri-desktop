//! Unit tests for QR payload parsing, Bidi/control spoofing defenses, single-language toast
//! validation, graceful missing-tool fallback, and isolated subprocess timeout/cap enforcement.
//!
//! - **What this file owns**: Offline unit tests for `qr_scan::{payload, runner, format_and_copy}`.
//! - **What this file does NOT own**: Live Wayland capture or host `zbarimg` execution.
//! - **Safety boundaries**: Uses synthetic PATH overrides without mutating global env vars.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use niridesk_design::{UiLocale, validate_single_language_copy};

use crate::error::CaptureError;
use crate::output::find_command_in_path;

use super::runner::run_isolated_bounded;
use super::*;

#[test]
fn parses_wifi_payload_with_escapes_open_networks_and_reordered_fields() {
    let escaped = r"WIFI:T:WPA2;S:My\;Home\,Net;P:pa\:ss\\word\;123;H:true;;";
    let payload = QrPayload::parse(escaped);
    assert_eq!(
        payload,
        QrPayload::Wifi(WifiPayload {
            auth: "WPA2".into(),
            ssid: "My;Home,Net".into(),
            password: Some(r"pa:ss\word;123".into()),
            hidden: true,
        })
    );
    assert_eq!(payload.kind_slug(), "wifi");
    assert_eq!(payload.preferred_copy_text(), r"pa:ss\word;123");

    let reordered_open = "WIFI:S:CafeGuest;T:nopass;;";
    let open_payload = QrPayload::parse(reordered_open);
    assert_eq!(
        open_payload,
        QrPayload::Wifi(WifiPayload {
            auth: "nopass".into(),
            ssid: "CafeGuest".into(),
            password: None,
            hidden: false,
        })
    );
    assert_eq!(open_payload.preferred_copy_text(), "CafeGuest");

    assert!(parse_wifi_payload("not a wifi payload").is_none());
    assert!(parse_wifi_payload("WIFI:T:WPA;;").is_none());
}

#[test]
fn classifies_urls_and_plain_text_without_executing() {
    let url = QrPayload::parse("https://archlinux.org/packages/\n");
    assert_eq!(url, QrPayload::Url("https://archlinux.org/packages/".into()));
    assert_eq!(url.kind_slug(), "url");
    assert_eq!(url.preferred_copy_text(), "https://archlinux.org/packages/");

    let not_url = QrPayload::parse("https://example.org has spaces");
    assert_eq!(
        not_url,
        QrPayload::Text("https://example.org has spaces".into())
    );

    let plain = QrPayload::parse("482913");
    assert_eq!(plain, QrPayload::Text("482913".into()));
}

#[test]
fn rejects_bidi_and_control_spoofing_in_urls_and_toast_summaries() {
    let bidi_url = "https://safe.example/\u{202E}txt.exe";
    assert!(!is_inert_http_url(bidi_url));
    let parsed_bidi = QrPayload::parse(bidi_url);
    assert!(matches!(parsed_bidi, QrPayload::Text(_)));
    assert!(!parsed_bidi.summary(UiLocale::EnUs).contains('\u{202E}'));
    assert!(parsed_bidi.summary(UiLocale::EnUs).contains("https://safe.example/txt.exe"));
    // Raw copy payload remains lossless.
    assert_eq!(parsed_bidi.preferred_copy_text(), bidi_url);

    let ctrl_url = "https://safe.example/\x1b[31m\0evil";
    assert!(!is_inert_http_url(ctrl_url));
    let parsed_ctrl = QrPayload::parse(ctrl_url);
    assert!(!parsed_ctrl.summary(UiLocale::ZhCn).contains('\x1b'));
    assert!(!parsed_ctrl.summary(UiLocale::ZhCn).contains('\0'));

    // Explicit QrPayload::Url summary also strips spoofing chars if constructed directly.
    let direct_url = QrPayload::Url("https://a.example/\u{2066}spoof\u{2069}\x07".into());
    assert!(!direct_url.summary(UiLocale::EnUs).contains('\u{2066}'));
    assert!(!direct_url.summary(UiLocale::EnUs).contains('\u{2069}'));
    assert!(!direct_url.summary(UiLocale::EnUs).contains('\x07'));

    // Wi-Fi SSID containing only control/Bidi chars falls back to localized Unnamed label.
    let spoof_wifi = WifiPayload {
        auth: "WPA2".into(),
        ssid: "\u{202E}\x1b\0".into(),
        password: None,
        hidden: false,
    };
    assert!(spoof_wifi.summary(UiLocale::ZhCn).contains("未命名网络"));
    assert!(spoof_wifi.summary(UiLocale::EnUs).contains("Unnamed"));
    assert_eq!(spoof_wifi.ssid, "\u{202E}\x1b\0");
}

#[test]
fn zbarimg_stdout_parser_handles_multi_code_and_crlf() {
    let out = parse_zbarimg_stdout(b"https://a.example\r\nWIFI:T:SAE;S:Lab;P:12345678;;\n\n");
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].kind_slug(), "url");
    assert_eq!(out[1].kind_slug(), "wifi");
}

#[test]
fn missing_zbarimg_in_empty_path_degrades_gracefully() {
    // Use a dedicated helper with direct PATH override check without mutating process env
    // unsafely across parallel threads.
    let found = find_command_in_path_var("zbarimg", Some(std::ffi::OsStr::new("/nonexistent")));
    assert!(found.is_none());

    let msg_zh =
        format_qr_error_toast(UiLocale::ZhCn, &CaptureError::MissingTool("zbarimg".into()));
    let msg_en =
        format_qr_error_toast(UiLocale::EnUs, &CaptureError::MissingTool("zbarimg".into()));
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &msg_zh), Ok(()));
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &msg_en), Ok(()));
}

#[test]
fn qr_ui_copy_passes_strict_single_language_validator() {
    for locale in UiLocale::ALL {
        for copy in collect_qr_ui_copy(locale) {
            assert_eq!(
                validate_single_language_copy(locale, &copy),
                Ok(()),
                "QR UI string {copy:?} violated strict {locale:?} policy"
            );
        }
    }
}

#[test]
fn isolated_runner_enforces_timeout_and_reaps_process_group() {
    let sh = find_command_in_path("sh").expect("/bin/sh must exist");
    let start = Instant::now();
    let res = run_isolated_bounded(
        &sh,
        &[std::ffi::OsStr::new("-c"), std::ffi::OsStr::new("sleep 5")],
        Duration::from_millis(120),
        MAX_QR_STDOUT_BYTES,
    );
    assert!(matches!(res, Err(CaptureError::CommandFailed(_))));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn qr_poll_interval_scales_responsively() {
    assert_eq!(
        qr_poll_interval(Duration::from_millis(0)),
        Duration::from_millis(5)
    );
    assert_eq!(
        qr_poll_interval(Duration::from_millis(49)),
        Duration::from_millis(5)
    );
    assert_eq!(
        qr_poll_interval(Duration::from_millis(50)),
        Duration::from_millis(15)
    );
    assert_eq!(
        qr_poll_interval(Duration::from_millis(249)),
        Duration::from_millis(15)
    );
    assert_eq!(
        qr_poll_interval(Duration::from_millis(250)),
        Duration::from_millis(25)
    );
    assert_eq!(
        qr_poll_interval(Duration::from_secs(2)),
        Duration::from_millis(25)
    );
}

#[test]
fn isolated_runner_caps_stdout_at_64kib() {
    let sh = find_command_in_path("sh").expect("/bin/sh must exist");
    let (_status, stdout, _stderr) = run_isolated_bounded(
        &sh,
        &[
            std::ffi::OsStr::new("-c"),
            std::ffi::OsStr::new("head -c 200000 /dev/zero | tr '\\0' 'A'"),
        ],
        Duration::from_secs(2),
        MAX_QR_STDOUT_BYTES,
    )
    .unwrap();
    assert_eq!(stdout.len(), MAX_QR_STDOUT_BYTES);
}

#[test]
fn parse_wifi_payload_rejects_multibyte_utf8_prefix_without_panicking() {
    for bad in ["ééé", "abc中", "中中中中", "WIFI:", ""] {
        assert!(parse_wifi_payload(bad).is_none(), "input {bad:?} must return None");
    }
    let valid = parse_wifi_payload("wifi:S:Home;;").expect("lowercase wifi prefix must parse");
    assert_eq!(valid.ssid, "Home");
}

fn find_command_in_path_var(bin: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_var = path_var?;
    use std::os::unix::fs::PermissionsExt;
    env::split_paths(path_var).find_map(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p)
            .ok()
            .filter(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .map(|_| p)
    })
}
