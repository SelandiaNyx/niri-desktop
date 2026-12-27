//! Unit tests for QR payload parsing, Bidi(17)/control(65)/Unicode-whitespace(18) spoofing
//! defenses, single-language toast validation, graceful missing-tool fallback, and isolated
//! subprocess path/timeout/cap enforcement.
//!
//! - **What this file owns**: Offline unit tests for `qr_scan::{payload, runner, format_and_copy}`.
//! - **What this file does NOT own**: Live Wayland capture or host `zbarimg` execution.
//! - **Safety boundaries**: Zero `env::set_var`, zero hardcoded host paths, clean RAII `TempDir`.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use niridesk_design::{UiLocale, validate_single_language_copy};

use crate::error::CaptureError;
use crate::output::find_command_in_path;
use crate::sanitize::BIDI_ALL_17;

use super::runner::run_isolated_bounded;
use super::*;

/// All 18 non-control, non-ASCII Unicode whitespace scalars (`\u{0085}` is in C1 controls).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 ASCII/Unicode C0 (`0x00..=0x1F`) and C1 (`0x7F..=0x9F`) control characters.
fn controls_65() -> Vec<char> {
    (0x00u8..=0x1F)
        .chain(0x7F..=0x9F)
        .map(char::from)
        .collect()
}

/// Minimal RAII temporary directory isolated per test by PID and monotonic counter.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-qr-scan-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create isolated temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn character_class_fixtures_match_canonical_counts() {
    let bidi: Vec<char> = BIDI_ALL_17.chars().collect();
    let ctrls = controls_65();
    assert_eq!(bidi.len(), 17);
    assert_eq!(ctrls.len(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);
    assert!(ctrls.iter().all(|c| c.is_control()));
    assert!(
        UNICODE_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && !bidi.contains(c))
    );
}

#[test]
fn parses_wifi_payload_with_escapes_open_networks_and_vendor_fields() {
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

    let reordered_open = "WIFI:S:CafeGuest;T:nopass;E:TTLS;A:anon;I:id;R:1;;";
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

    // Empty password keeps `password: None`; unknown escape and trailing backslash stay literal.
    let edge = r"WIFI:t:wpa;s:Lab\xNet\;p:;h:1;;";
    let edge_wifi = parse_wifi_payload(edge).expect("lowercase keys must parse");
    assert_eq!(edge_wifi.auth, "wpa");
    assert_eq!(edge_wifi.ssid, r"Lab\xNet;p:");
    assert_eq!(edge_wifi.password, None);
    assert!(edge_wifi.hidden);

    let trailing_bs = parse_wifi_payload(r"WIFI:S:Edge\;").expect("trailing escaped semicolon");
    assert_eq!(trailing_bs.ssid, "Edge;");
    let lone_bs = parse_wifi_payload(r"WIFI:S:Lone\").expect("trailing lone backslash");
    assert_eq!(lone_bs.ssid, r"Lone\");

    let empty_p_hidden_0 =
        parse_wifi_payload("WIFI:T:WPA3;S:Office;P:;H:0;;").expect("empty P: must parse");
    assert_eq!(empty_p_hidden_0.password, None);
    assert!(!empty_p_hidden_0.hidden);

    // `readable_card` formats cleanly in both locales.
    for loc in UiLocale::ALL {
        let card = empty_p_hidden_0.readable_card(loc);
        assert!(card.contains("Office"));
        assert!(!card.is_empty());
    }
    let full_card_en = match &payload {
        QrPayload::Wifi(w) => w.readable_card(UiLocale::EnUs),
        _ => panic!("expected wifi"),
    };
    assert!(full_card_en.contains("Hidden: yes"));
    assert!(full_card_en.contains(r"Password: pa:ss\word;123"));

    assert!(parse_wifi_payload("not a wifi payload").is_none());
    assert!(parse_wifi_payload("WIFI:T:WPA;;").is_none());
}

#[test]
fn wifi_summary_with_empty_some_password_exhibits_inconsistency() {
    // NOTE: Prod inconsistency in `payload.rs` (`WifiPayload::summary` checks
    // `self.password.is_some()` instead of `self.copyable_password().is_some()`).
    // Manually constructed `WifiPayload { password: Some(""), .. }` claims a password is ready
    // in `summary()`, while `copyable_password()` is `None` and `preferred_copy_text()` returns
    // the SSID.
    let w = WifiPayload {
        auth: "WPA2".into(),
        ssid: "GuestNet".into(),
        password: Some(String::new()),
        hidden: false,
    };
    assert_eq!(w.copyable_password(), None);
    assert_eq!(QrPayload::Wifi(w.clone()).preferred_copy_text(), "GuestNet");
    assert!(w.summary(UiLocale::ZhCn).contains("含密码"));
    assert!(w.summary(UiLocale::EnUs).contains("password ready"));
}

#[test]
fn classifies_urls_and_plain_text_without_executing() {
    let url = QrPayload::parse("https://archlinux.org/packages/\n");
    assert_eq!(url, QrPayload::Url("https://archlinux.org/packages/".into()));
    assert_eq!(url.kind_slug(), "url");
    assert_eq!(url.preferred_copy_text(), "https://archlinux.org/packages/");

    assert!(is_inert_http_url("HTTPS://EXAMPLE.ORG/PATH"));
    assert!(is_inert_http_url("http://ab"));
    assert!(is_inert_http_url("https://a"));
    // NOTE: Prod bug in `payload.rs:241`: `is_inert_http_url` compares `s.len() > "https://".len()`
    // (8) regardless of scheme, so valid 1-char `http://a` (len 8) is rejected while `https://a`
    // (len 9) is accepted.
    assert!(!is_inert_http_url("http://a"));
    assert!(!is_inert_http_url("https://"));
    assert!(!is_inert_http_url("http://"));
    assert!(!is_inert_http_url("ftp://example.org/file"));
    assert!(!is_inert_http_url("javascript:alert(1)"));

    let not_url = QrPayload::parse("https://example.org has spaces");
    assert_eq!(
        not_url,
        QrPayload::Text("https://example.org has spaces".into())
    );

    let plain = QrPayload::parse("482913");
    assert_eq!(plain, QrPayload::Text("482913".into()));
}

#[test]
fn rejects_all_bidi17_controls65_and_unicode_ws18_in_urls_and_summaries() {
    let bidi_chars: Vec<char> = BIDI_ALL_17.chars().collect();
    let ctrls = controls_65();

    for ch in bidi_chars.iter().copied().chain(ctrls.iter().copied()) {
        let hostile_url = format!("https://safe.example/{ch}txt.exe");
        assert!(
            !is_inert_http_url(&hostile_url),
            "URL check must reject U+{:04X}",
            ch as u32
        );
        let parsed = QrPayload::parse(&hostile_url);
        assert!(
            matches!(parsed, QrPayload::Text(_)),
            "hostile URL with U+{:04X} must downgrade to Text",
            ch as u32
        );
        for loc in UiLocale::ALL {
            let sum = parsed.summary(loc);
            assert!(
                !sum.contains(ch),
                "summary must strip U+{:04X} in {loc:?}: {sum:?}",
                ch as u32
            );
        }
        // Raw clipboard payload remains lossless for chars not trimmed at trailing CR/LF.
        if !matches!(ch, '\r' | '\n') {
            assert_eq!(parsed.preferred_copy_text(), hostile_url);
        }

        // Directly constructed `QrPayload::Url` also strips Bidi/controls in `summary()`.
        let direct = QrPayload::Url(hostile_url);
        let direct_sum = direct.summary(UiLocale::EnUs);
        if !matches!(ch, ' ') {
            assert!(
                !direct_sum.contains(ch),
                "direct Url summary must strip U+{:04X}",
                ch as u32
            );
        }
    }

    // All 18 non-control non-ASCII Unicode whitespace scalars reject URL classification.
    for ws in UNICODE_WS_18 {
        let ws_url = format!("https://safe.example/{ws}path");
        assert!(
            !is_inert_http_url(&ws_url),
            "URL check must reject Unicode whitespace U+{:04X}",
            ws as u32
        );
    }

    // NOTE: In `payload.rs` (`sanitize_qr_display_preview`), only `\r` and `\n` become `' '`;
    // `\t`, `\x0B`, `\x0C`, and `\u{0085}` are dropped as controls, fusing adjacent tokens.
    let tab_text = QrPayload::Text("alpha\tbeta".into());
    assert_eq!(tab_text.summary(UiLocale::EnUs), "Text: alphabeta");
    let nl_text = QrPayload::Text("alpha\nbeta".into());
    assert_eq!(nl_text.summary(UiLocale::EnUs), "Text: alpha beta");

    // Wi-Fi SSID containing only control/Bidi chars falls back to localized Unnamed label.
    let mut invisible_ssid: String = BIDI_ALL_17.to_string();
    invisible_ssid.extend(controls_65());
    let spoof_wifi = WifiPayload {
        auth: "WPA2".into(),
        ssid: invisible_ssid.clone(),
        password: None,
        hidden: false,
    };
    assert!(spoof_wifi.summary(UiLocale::ZhCn).contains("未命名网络"));
    assert!(spoof_wifi.summary(UiLocale::EnUs).contains("Unnamed"));
    assert_eq!(spoof_wifi.ssid, invisible_ssid);
}

#[test]
fn summary_truncates_at_48_chars_safely_for_ascii_and_cjk() {
    let ascii_48 = "a".repeat(48);
    assert_eq!(
        QrPayload::Text(ascii_48.clone()).summary(UiLocale::EnUs),
        format!("Text: {ascii_48}")
    );
    let ascii_49 = "a".repeat(49);
    let truncated_ascii = QrPayload::Text(ascii_49).summary(UiLocale::EnUs);
    assert!(truncated_ascii.ends_with('…'));
    assert_eq!(truncated_ascii.chars().count(), "Text: ".len() + 48 + 1);

    let cjk_49 = "码".repeat(49);
    let truncated_cjk = QrPayload::Text(cjk_49).summary(UiLocale::ZhCn);
    assert!(truncated_cjk.ends_with('…'));
    assert_eq!(truncated_cjk.chars().count(), "文本：".chars().count() + 48 + 1);
}

#[test]
fn zbarimg_stdout_parser_handles_multi_code_crlf_and_invalid_utf8() {
    let out = parse_zbarimg_stdout(b"https://a.example\r\nWIFI:T:SAE;S:Lab;P:12345678;;\n\r\n\r\n");
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].kind_slug(), "url");
    assert_eq!(out[1].kind_slug(), "wifi");

    let lossy = parse_zbarimg_stdout(&[0xFF, 0xFE, b'o', b'k', b'\n']);
    assert_eq!(lossy.len(), 1);
    assert!(matches!(&lossy[0], QrPayload::Text(t) if t.ends_with("ok")));
}

#[test]
fn toast_formatters_cover_empty_multi_clipboard_states_and_all_errors() {
    for loc in UiLocale::ALL {
        let empty = format_qr_result_toast(loc, &QrScanResult::empty());
        assert_eq!(validate_single_language_copy(loc, &empty), Ok(()));
    }

    let wifi_pw = QrPayload::Wifi(WifiPayload {
        auth: "WPA2".into(),
        ssid: "Home".into(),
        password: Some("secret123".into()),
        hidden: true,
    });
    let wifi_open = QrPayload::Wifi(WifiPayload {
        auth: "nopass".into(),
        ssid: "Cafe".into(),
        password: None,
        hidden: false,
    });
    let multi_copied = QrScanResult {
        raw: "multi".into(),
        payloads: vec![wifi_pw, wifi_open.clone(), QrPayload::Text("extra".into())],
        copied_to_clipboard: true,
    };
    let zh_multi = format_qr_result_toast(UiLocale::ZhCn, &multi_copied);
    assert!(zh_multi.starts_with("已复制密码"));
    assert!(zh_multi.contains("（另 2 项）"));
    let en_multi = format_qr_result_toast(UiLocale::EnUs, &multi_copied);
    assert!(en_multi.starts_with("Password copied"));
    assert!(en_multi.contains("(+2 more)"));

    let single_unavailable = QrScanResult {
        raw: "open".into(),
        payloads: vec![wifi_open],
        copied_to_clipboard: false,
    };
    let zh_unavail = format_qr_result_toast(UiLocale::ZhCn, &single_unavailable);
    assert!(zh_unavail.starts_with("已识别（剪贴板不可用）"));
    let en_unavail = format_qr_result_toast(UiLocale::EnUs, &single_unavailable);
    assert!(en_unavail.starts_with("Detected (clipboard unavailable)"));

    let errors = [
        CaptureError::MissingTool("zbarimg".into()),
        CaptureError::CommandFailed("timeout".into()),
        CaptureError::Io(std::io::Error::other("io")),
        CaptureError::Cancelled,
    ];
    for err in &errors {
        for loc in UiLocale::ALL {
            let msg = format_qr_error_toast(loc, err);
            assert!(!msg.is_empty());
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }
    }
}

#[test]
fn missing_zbarimg_in_empty_path_degrades_gracefully() {
    let temp = TempDir::new("empty-path");
    let nonexec = temp.path().join("zbarimg");
    fs::write(&nonexec, "#!/bin/sh\n").expect("write stub");
    fs::set_permissions(&nonexec, fs::Permissions::from_mode(0o644)).expect("chmod 644");

    // Non-executable file and nonexistent directory both resolve to None.
    assert!(find_command_in_path_var("zbarimg", Some(temp.path().as_os_str())).is_none());
    let missing = temp.path().join("missing-subdir");
    assert!(find_command_in_path_var("zbarimg", Some(missing.as_os_str())).is_none());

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
fn qr_poll_interval_scales_responsively_including_max_duration() {
    assert_eq!(qr_poll_interval(Duration::from_millis(0)), Duration::from_millis(5));
    assert_eq!(qr_poll_interval(Duration::from_millis(49)), Duration::from_millis(5));
    assert_eq!(qr_poll_interval(Duration::from_millis(50)), Duration::from_millis(15));
    assert_eq!(qr_poll_interval(Duration::from_millis(249)), Duration::from_millis(15));
    assert_eq!(qr_poll_interval(Duration::from_millis(250)), Duration::from_millis(25));
    assert_eq!(qr_poll_interval(Duration::from_secs(2)), Duration::from_millis(25));
    assert_eq!(qr_poll_interval(Duration::MAX), Duration::from_millis(25));
}

#[test]
fn isolated_runner_rejects_invalid_and_unsafe_binary_paths() {
    let temp = TempDir::new("bad-bins");
    let nonexec = temp.path().join("nonexec");
    fs::write(&nonexec, "#!/bin/sh\n").expect("write nonexec");
    fs::set_permissions(&nonexec, fs::Permissions::from_mode(0o644)).expect("chmod 644");

    let broken_link = temp.path().join("broken");
    std::os::unix::fs::symlink(temp.path().join("does-not-exist"), &broken_link)
        .expect("create broken symlink");

    let traversal = temp.path().join("..").join("bin").join("sh");
    let ctrl_path = PathBuf::from(format!("{}/bad\nbin", temp.path().display()));
    let nul_path = PathBuf::from(format!("{}/bad\0bin", temp.path().display()));

    let bad_paths: Vec<PathBuf> = vec![
        PathBuf::new(),
        PathBuf::from("sh"),
        traversal,
        ctrl_path,
        nul_path,
        temp.path().to_path_buf(),
        nonexec,
        broken_link,
        temp.path().join("missing"),
    ];
    for p in bad_paths {
        let res = run_isolated_bounded(&p, &[], Duration::from_millis(100), MAX_QR_STDOUT_BYTES);
        assert!(
            matches!(res, Err(CaptureError::CommandFailed(_))),
            "expected rejection for path {p:?}, got {res:?}"
        );
    }
}

#[test]
fn isolated_runner_enforces_timeout_and_reaps_process_group() {
    let sh = find_command_in_path("sh").expect("/bin/sh must exist");
    let start = Instant::now();
    let res = run_isolated_bounded(
        &sh,
        &[std::ffi::OsStr::new("-c"), std::ffi::OsStr::new("sleep 5 & wait")],
        Duration::from_millis(120),
        MAX_QR_STDOUT_BYTES,
    );
    assert!(matches!(res, Err(CaptureError::CommandFailed(_))));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn isolated_runner_caps_stdout_and_stderr_and_preserves_exit_status() {
    let sh = find_command_in_path("sh").expect("/bin/sh must exist");
    let (status, stdout, stderr) = run_isolated_bounded(
        &sh,
        &[
            std::ffi::OsStr::new("-c"),
            std::ffi::OsStr::new(
                "head -c 200000 /dev/zero | tr '\\0' 'A'; head -c 40000 /dev/zero | tr '\\0' 'E' >&2; exit 4",
            ),
        ],
        Duration::from_secs(2),
        MAX_QR_STDOUT_BYTES,
    )
    .expect("capped runner must succeed without pipe deadlock");
    assert_eq!(status.code(), Some(4));
    assert_eq!(stdout.len(), MAX_QR_STDOUT_BYTES);
    assert_eq!(stderr.len(), 16 * 1024);

    let (_st, zero_out, _err) = run_isolated_bounded(
        &sh,
        &[std::ffi::OsStr::new("-c"), std::ffi::OsStr::new("printf 'hello'")],
        Duration::from_secs(2),
        0,
    )
    .expect("max_stdout=0 must drain safely");
    assert!(zero_out.is_empty());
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
    env::split_paths(path_var).find_map(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p)
            .ok()
            .filter(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .map(|_| p)
    })
}
