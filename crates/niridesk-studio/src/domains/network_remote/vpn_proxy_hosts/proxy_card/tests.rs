//! Unit tests for Card `"net-proxy"` credential masking, Bidi/control sanitization, and
//! pure single-language error formatting (`network_remote::vpn_proxy_hosts::proxy_card`).
//!
//! - **Owns**: Pure headless tests (no GTK display required).
//! - **Does NOT own**: Live `~/.config/environment.d/60-niridesk-proxy.conf` writes.

use niridesk_ipc::UiLocale;
use niridesk_sys::validate_proxy_url;

use super::sanitize::{
    format_proxy_disable_error, format_proxy_enable_validation_error, format_proxy_probe_error,
    format_proxy_save_error, format_proxy_toggle_error, format_proxy_validation_error,
    mask_proxy_credentials, sanitize_proxy_display_text, sanitize_proxy_error,
};

#[test]
fn sanitize_proxy_display_text_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    // Line breaks and tabs normalize to single spaces BEFORE `is_control()` strips other controls,
    // while Bidi overrides/isolates/marks and C0/C1 controls disappear cleanly.
    let raw = "  alpha\r\nbeta\t\u{202E}gamma\u{2066}\u{0007}\u{00A0}\u{00A0}delta\u{200F}  ";
    assert_eq!(sanitize_proxy_display_text(raw, 64), "alpha beta gamma delta");

    // Trailing space immediately before `'…'` must be trimmed after truncation.
    assert_eq!(sanitize_proxy_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_proxy_display_text("hello   world", 7), "hello…");
    assert_eq!(sanitize_proxy_display_text("hello   world", 8), "hello w…");
    assert_eq!(sanitize_proxy_display_text("abc", 0), "");
    assert_eq!(sanitize_proxy_display_text("\r\n\u{202E}\u{0007}\t", 16), "");

    // Pure single-language empty-error fallback across all localized formatters.
    assert_eq!(
        format_proxy_probe_error("\u{202E}\n\t", UiLocale::ZhCn),
        "读取系统代理配置失败：未知错误"
    );
    assert_eq!(
        format_proxy_probe_error("\u{202E}\n\t", UiLocale::EnUs),
        "Failed reading system proxy config: unknown error"
    );
    assert_eq!(
        format_proxy_disable_error("  ", UiLocale::EnUs),
        "Failed disabling proxy: unknown error"
    );
    assert_eq!(
        format_proxy_save_error(" ", UiLocale::ZhCn),
        "保存代理配置失败：未知错误"
    );
    assert_eq!(
        format_proxy_toggle_error("\u{0000}", UiLocale::ZhCn),
        "切换代理状态失败：未知错误"
    );
    assert_eq!(
        format_proxy_enable_validation_error("\u{2066}", UiLocale::EnUs),
        "Cannot enable proxy: unknown error"
    );
}

#[test]
fn mask_proxy_credentials_redacts_userinfo_in_real_validation_errors_and_preserves_non_secrets() {
    // Passwords with '@', IPv6 hosts, uppercase schemes, multiple URLs, and paths/queries.
    assert_eq!(
        mask_proxy_credentials(
            "HTTP://alice:p@ss@127.0.0.1:7890/sub?email=a@b.com and socks5h://tok@[::1]:1080"
        ),
        "HTTP://***@127.0.0.1:7890/sub?email=a@b.com and socks5h://***@[::1]:1080"
    );

    // Non-credential URLs and email addresses remain untouched.
    assert_eq!(
        mask_proxy_credentials("http://127.0.0.1:7890 mailto user@example.com"),
        "http://127.0.0.1:7890 mailto user@example.com"
    );

    // Quoted Rust Debug error containing whitespace and an escaped quote in the password.
    let debug_err =
        "proxy URL contains invalid characters or whitespace: \"http://alice:my \\\"s3cr3t\\\" pass@127.0.0.1:7890\"";
    let masked_debug = mask_proxy_credentials(debug_err);
    assert!(!masked_debug.contains("alice"));
    assert!(!masked_debug.contains("s3cr3t"));
    assert!(masked_debug.contains("\"http://***@127.0.0.1:7890\""));

    // End-to-end against real `niridesk_sys::validate_proxy_url` errors (which embed `{trimmed:?}`).
    let bad_path_err = validate_proxy_url("http://alice:Sup3rSecret@127.0.0.1:7890/leak")
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(bad_path_err.contains("Sup3rSecret"));
    let ui_msg_zh = format_proxy_validation_error(&bad_path_err, UiLocale::ZhCn);
    assert!(!ui_msg_zh.contains("Sup3rSecret"));
    assert!(!ui_msg_zh.contains("alice"));
    assert!(ui_msg_zh.contains("http://***@127.0.0.1:7890/leak"));
    assert!(ui_msg_zh.starts_with("代理参数校验失败："));

    let bad_ws_err = validate_proxy_url("socks5h://bob:Hunter 2@127.0.0.1:1080")
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    let sanitized_ws = sanitize_proxy_error(&bad_ws_err, 200);
    assert!(!sanitized_ws.contains("Hunter"));
    assert!(!sanitized_ws.contains("bob"));
    assert!(sanitized_ws.contains("socks5h://***@127.0.0.1:1080"));
}
