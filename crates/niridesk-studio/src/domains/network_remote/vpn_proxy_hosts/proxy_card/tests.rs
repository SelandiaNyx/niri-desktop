//! Unit tests for Card `"net-proxy"` credential masking, Bidi/control sanitization, and
//! pure single-language error formatting (`network_remote::vpn_proxy_hosts::proxy_card`).
//!
//! - **Owns**: Deterministic pure-Rust headless tests (zero GTK display, zero `env::set_var`,
//!   zero hardcoded host paths).
//! - **Does NOT own**: Live `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf` writes.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::validate_proxy_url;

use super::sanitize::{
    PROXY_ERROR_MAX_CHARS, format_proxy_disable_error, format_proxy_enable_validation_error,
    format_proxy_probe_error, format_proxy_save_error, format_proxy_toggle_error,
    format_proxy_validation_error, mask_proxy_credentials, sanitize_proxy_display_text,
    sanitize_proxy_error,
};

type ErrorFormatter = fn(&str, UiLocale) -> String;

/// Exact canonical 17 Unicode Bidi / invisible format code points stripped by Studio sanitizers.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ERROR_FORMATTERS: [(ErrorFormatter, &str, &str); 6] = [
    (
        format_proxy_probe_error,
        "读取系统代理配置失败：",
        "Failed reading system proxy config: ",
    ),
    (
        format_proxy_validation_error,
        "代理参数校验失败：",
        "Invalid proxy settings: ",
    ),
    (
        format_proxy_save_error,
        "保存代理配置失败：",
        "Failed saving proxy drop-in: ",
    ),
    (
        format_proxy_disable_error,
        "停用代理失败：",
        "Failed disabling proxy: ",
    ),
    (
        format_proxy_enable_validation_error,
        "无法启用代理：",
        "Cannot enable proxy: ",
    ),
    (
        format_proxy_toggle_error,
        "切换代理状态失败：",
        "Failed toggling proxy: ",
    ),
];

const _: () = {
    // Error display cap must stay strictly positive and bounded for compact Studio labels.
    assert!(PROXY_ERROR_MAX_CHARS >= 32);
    assert!(PROXY_ERROR_MAX_CHARS <= 512);
    // Verify canonical Bidi table has exactly 17 strictly ascending unique code points.
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        assert!((ALL_17_BIDI_CHARS[i - 1] as u32) < (ALL_17_BIDI_CHARS[i] as u32));
        i += 1;
    }
    assert!(ERROR_FORMATTERS.len() == 6);
};

#[test]
fn sanitize_proxy_display_text_strips_all_17_bidi_and_normalizes_unicode_whitespace() {
    let mut hostile = String::from("  alpha");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str(
        "\r\nbeta\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{2000}\u{2007}\u{2028}\u{2029}\u{202F}\u{3000}",
    );
    hostile.push_str("gamma\x00\x07\x1B\x1F\x7F\u{0080}\u{009F}delta  ");

    let clean = sanitize_proxy_display_text(&hostile, 128);
    assert_eq!(clean, "alpha beta gammadelta");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in ALL_17_BIDI_CHARS {
        assert!(!clean.contains(forbidden), "leaked {forbidden:?}");
    }

    // Individually confirm every single canonical Bidi char disappears without fusing spaces.
    for ch in ALL_17_BIDI_CHARS {
        let input = format!("left{ch}right");
        assert_eq!(
            sanitize_proxy_display_text(&input, 32),
            "leftright",
            "Bidi char {ch:?} was not stripped"
        );
    }

    // Invisible-only, control-only, and whitespace-only strings collapse to empty.
    let mut invisible = String::from(" \r\n\t\x00\x07\x1B\x7F\u{0085}\u{00A0}\u{3000}");
    invisible.extend(ALL_17_BIDI_CHARS);
    assert_eq!(sanitize_proxy_display_text(&invisible, 64), "");
    assert_eq!(sanitize_proxy_display_text("", 64), "");
}

#[test]
fn sanitize_proxy_display_text_truncates_on_scalar_boundaries_and_trims_before_ellipsis() {
    assert_eq!(sanitize_proxy_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_proxy_display_text("hello   world", 7), "hello…");
    assert_eq!(sanitize_proxy_display_text("hello   world", 8), "hello w…");
    assert_eq!(sanitize_proxy_display_text("abc", 3), "abc");
    assert_eq!(sanitize_proxy_display_text("abc", 2), "a…");
    assert_eq!(sanitize_proxy_display_text("abc", 1), "…");
    assert_eq!(sanitize_proxy_display_text("a", 1), "a");
    assert_eq!(sanitize_proxy_display_text("abc", 0), "");

    // Multibyte CJK and 4-byte emoji must truncate strictly by Unicode scalar value.
    assert_eq!(sanitize_proxy_display_text("代理配置异常测试", 5), "代理配置…");
    assert_eq!(sanitize_proxy_display_text("🔒🚀⚡🌐🔧", 3), "🔒🚀…");
    assert_eq!(sanitize_proxy_display_text("代理 错误信息", 4), "代理…");
}

#[test]
fn all_proxy_error_formatters_are_locale_pure_bounded_and_fallback_when_empty() {
    let empty_inputs = ["", "   ", "\r\n\t", "\x00\x07\x1B", "\u{202E}\u{2066}\u{FEFF}"];

    for (fmt, prefix_zh, prefix_en) in ERROR_FORMATTERS {
        for raw in empty_inputs {
            let zh = fmt(raw, UiLocale::ZhCn);
            let en = fmt(raw, UiLocale::EnUs);
            assert_eq!(zh, format!("{prefix_zh}未知错误"));
            assert_eq!(en, format!("{prefix_en}unknown error"));
            assert!(
                validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(),
                "ZhCn purity failed: {zh}"
            );
            assert!(
                validate_single_language_copy(UiLocale::EnUs, &en).is_ok(),
                "EnUs purity failed: {en}"
            );
        }

        // Prefix itself must remain pure when paired with a very long sanitized detail string.
        let long_err = "错误 ".repeat(PROXY_ERROR_MAX_CHARS);
        let zh_long = fmt(&long_err, UiLocale::ZhCn);
        assert!(zh_long.starts_with(prefix_zh));
        let zh_detail = zh_long.strip_prefix(prefix_zh).unwrap_or("");
        assert!(zh_detail.chars().count() <= PROXY_ERROR_MAX_CHARS);
        assert!(zh_detail.ends_with('…'));
        assert!(!zh_detail.ends_with(" …"));

        let long_en = "timeout ".repeat(PROXY_ERROR_MAX_CHARS);
        let en_long = fmt(&long_en, UiLocale::EnUs);
        assert!(en_long.starts_with(prefix_en));
        let en_detail = en_long.strip_prefix(prefix_en).unwrap_or("");
        assert!(en_detail.chars().count() <= PROXY_ERROR_MAX_CHARS);
        assert!(en_detail.ends_with('…'));
        assert!(!en_detail.ends_with(" …"));
    }
}

#[test]
fn mask_proxy_credentials_handles_complex_urls_schemes_ipv6_and_non_secrets() {
    // Passwords with '@', IPv6 hosts, uppercase schemes, custom scheme chars (+, -, .),
    // empty userinfo, multiple URLs, and paths/queries containing '@'.
    assert_eq!(
        mask_proxy_credentials(
            "HTTP://alice:p@ss@127.0.0.1:7890/sub?email=a@b.com and socks5h://tok@[::1]:1080"
        ),
        "HTTP://***@127.0.0.1:7890/sub?email=a@b.com and socks5h://***@[::1]:1080"
    );
    assert_eq!(
        mask_proxy_credentials("socks5+tls://u:p@[2001:db8::1]:1080"),
        "socks5+tls://***@[2001:db8::1]:1080"
    );
    assert_eq!(
        mask_proxy_credentials("my-proxy.1://a:b@c@d@127.0.0.1:3128"),
        "my-proxy.1://***@127.0.0.1:3128"
    );
    assert_eq!(
        mask_proxy_credentials("http://@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    // Preceding punctuation ':' does not belong to scheme bytes.
    assert_eq!(
        mask_proxy_credentials("proxy:http://alice:pw@127.0.0.1:7890"),
        "proxy:http://***@127.0.0.1:7890"
    );
    // Adjacent credentials followed by unquoted delimiters terminate cleanly at the host boundary.
    assert_eq!(
        mask_proxy_credentials("(http://alice:pw@127.0.0.1:7890), https://bob:pw2@127.0.0.1:8080;"),
        "(http://***@127.0.0.1:7890), https://***@127.0.0.1:8080;"
    );

    // Non-credential URLs, emails, bare separators, and truncated schemes remain untouched.
    for untouched in [
        "",
        "http://127.0.0.1:7890 mailto user@example.com",
        "://alice:pw@127.0.0.1:7890",
        "trailing://",
        "http://",
        "http://alice:secret_without_at",
        "no urls here at all",
    ] {
        assert_eq!(mask_proxy_credentials(untouched), untouched);
    }

    // Quoted unescaped delimiters (',', ';', ')', '>') are safe inside Debug double quotes.
    let quoted_delims = "\"http://alice:pa,ss;1)2>3@127.0.0.1:7890\"";
    assert_eq!(
        mask_proxy_credentials(quoted_delims),
        "\"http://***@127.0.0.1:7890\""
    );
}

#[test]
fn mask_proxy_credentials_redacts_real_validate_proxy_url_debug_errors() {
    // Escaped quotes, backslashes, whitespace, control escapes, and Bidi escapes emitted by
    // `{trimmed:?}` inside `niridesk_sys::validate_proxy_url`.
    let cases: [(&str, &str, &str); 6] = [
        (
            "http://alice:Sup3rSecret@127.0.0.1:7890/leak",
            "Sup3rSecret",
            "http://***@127.0.0.1:7890/leak",
        ),
        (
            "socks5h://bob:Hunter 2@127.0.0.1:1080",
            "Hunter",
            "socks5h://***@127.0.0.1:1080",
        ),
        (
            "http://carol:my \"s3cr3t\" pass@127.0.0.1:7890",
            "s3cr3t",
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://dave:back\\slash@127.0.0.1:7890",
            "slash",
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://eve:line\nbreak@127.0.0.1:7890",
            "break",
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://frank:bidi\u{202E}hide@127.0.0.1:7890",
            "hide",
            "http://***@127.0.0.1:7890",
        ),
    ];

    for (url, secret, expected_fragment) in cases {
        let raw_err = validate_proxy_url(url)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(!raw_err.is_empty(), "expected validation error for {url}");
        let ui_zh = format_proxy_validation_error(&raw_err, UiLocale::ZhCn);
        assert!(!ui_zh.contains(secret), "secret leaked in {ui_zh}");
        assert!(
            ui_zh.contains(expected_fragment),
            "missing {expected_fragment:?} in {ui_zh}"
        );
        assert!(ui_zh.starts_with("代理参数校验失败："));
        assert!(ui_zh.chars().count() <= "代理参数校验失败：".chars().count() + PROXY_ERROR_MAX_CHARS);

        let sanitized_en = format_proxy_enable_validation_error(&raw_err, UiLocale::EnUs);
        assert!(!sanitized_en.contains(secret), "secret leaked in {sanitized_en}");
        assert!(sanitized_en.starts_with("Cannot enable proxy: "));
    }

    // Multiple credentials separated by '@' without path segment: `sanitize_proxy_error` masks
    // before sanitizing Bidi/controls so masked host stays intact.
    let raw_multi_at = validate_proxy_url("http://u:p@ss@127.0.0.1:7890")
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    let masked_multi_at = sanitize_proxy_error(&raw_multi_at, PROXY_ERROR_MAX_CHARS);
    assert!(!masked_multi_at.contains("u:p"));
    assert!(masked_multi_at.contains("http://***@127.0.0.1:7890"));
}

#[test]
fn mask_proxy_credentials_redacts_delimiters_nested_schemes_and_sibling_edges() {
    // Real `validate_proxy_url` Debug errors containing '/', '?', '#', or nested "://" inside
    // passwords MUST redact all credentials while keeping host:port intact (zero secret leak).
    for (url, leaked_parts, expected_fragment) in [
        (
            "http://alice:pa/ss@127.0.0.1:7890",
            &["alice", "pa/ss"][..],
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://alice:pa?ss@127.0.0.1:7890",
            &["alice", "pa?ss"][..],
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://alice:pa#ss@127.0.0.1:7890",
            &["alice", "pa#ss"][..],
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://alice:http://pass@127.0.0.1:7890",
            &["alice", "http://pass"][..],
            "http://***@127.0.0.1:7890",
        ),
        (
            "http://alice:1234/56@127.0.0.1:7890/leak",
            &["alice", "1234/56"][..],
            "http://***@127.0.0.1:7890/leak",
        ),
        (
            "http://alice:pa/ss@127.0.0.1:7890/sub?email=a@b.com",
            &["alice", "pa/ss"][..],
            "http://***@127.0.0.1:7890/sub?email=a@b.com",
        ),
        (
            "http://alice:pa/ss@[::1]:1080/leak",
            &["alice", "pa/ss"][..],
            "http://***@[::1]:1080/leak",
        ),
        (
            "http://alice:pa/ss@proxy.local",
            &["alice", "pa/ss"][..],
            "http://***@proxy.local",
        ),
    ] {
        let raw_err = validate_proxy_url(url)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(!raw_err.is_empty(), "expected validation error for {url}");
        let out = mask_proxy_credentials(&raw_err);
        for leaked in leaked_parts {
            assert!(!out.contains(leaked), "leaked {leaked:?} in {out}");
        }
        assert!(out.contains(expected_fragment), "missing {expected_fragment:?} in {out}");

        let ui_zh = format_proxy_validation_error(&raw_err, UiLocale::ZhCn);
        for leaked in leaked_parts {
            assert!(!ui_zh.contains(leaked), "leaked {leaked:?} in {ui_zh}");
        }
        assert!(ui_zh.contains(expected_fragment), "missing {expected_fragment:?} in {ui_zh}");
    }

    // Sibling edges:
    // - Unquoted delimiters ',', ';', ')', '>' inside passwords before '@host:port'.
    assert_eq!(
        mask_proxy_credentials("http://alice:pa,ss@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:pa;ss@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:pa)ss@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:pa>ss@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    // - Unquoted sibling URLs separated by delimiters must NOT swallow the earlier URL.
    assert_eq!(
        mask_proxy_credentials("http://127.0.0.1:7890,http://alice:pw@127.0.0.1:8080"),
        "http://127.0.0.1:7890,http://***@127.0.0.1:8080"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:pw@127.0.0.1:7890,foo,http://bob:pw2@127.0.0.1:8080"),
        "http://***@127.0.0.1:7890,foo,http://***@127.0.0.1:8080"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:pa,ss@127.0.0.1:7890,http://bob:pw2@127.0.0.1:8080"),
        "http://***@127.0.0.1:7890,http://***@127.0.0.1:8080"
    );
    // - Unquoted delimiters '/', '?', '#', and nested '://' before '@host:port'.
    assert_eq!(
        mask_proxy_credentials("http://alice:pa/ss@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:http://pass@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    // - Quoted URL without credentials carrying query email must remain untouched.
    assert_eq!(
        mask_proxy_credentials("\"http://127.0.0.1:7890/sub?email=a@b.com\""),
        "\"http://127.0.0.1:7890/sub?email=a@b.com\""
    );
    // - Single-quoted backslash escape (`\'` and `\\`) must not end the quoted span early.
    assert_eq!(
        mask_proxy_credentials("'http://alice:p\\'ss@127.0.0.1:7890'"),
        "'http://***@127.0.0.1:7890'"
    );
    assert_eq!(
        mask_proxy_credentials("'http://alice:back\\\\slash@127.0.0.1:7890'"),
        "'http://***@127.0.0.1:7890'"
    );
    // - Leading digit before RFC 3986 scheme trims to `http://` instead of leaking creds.
    assert_eq!(
        mask_proxy_credentials("1http://alice:pass@127.0.0.1:7890"),
        "1http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("123://alice:pass@127.0.0.1:7890"),
        "123://alice:pass@127.0.0.1:7890"
    );
    // - Unquoted raw newline / NBSP stay token boundaries so prose/multi-line errors are safe,
    //   while quoted NBSP and Debug-escaped `\n` redact cleanly.
    assert_eq!(
        mask_proxy_credentials("http://alice:p\nss@127.0.0.1:7890"),
        "http://alice:p\nss@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://alice:p\u{00A0}ss@127.0.0.1:7890"),
        "http://alice:p\u{00A0}ss@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://127.0.0.1:7890\nowner: ops@example.com"),
        "http://127.0.0.1:7890\nowner: ops@example.com"
    );
    assert_eq!(
        mask_proxy_credentials("\"http://alice:p\u{00A0}ss@127.0.0.1:7890\""),
        "\"http://***@127.0.0.1:7890\""
    );
}

#[test]
fn sanitize_proxy_error_idempotence_boundaries_and_credential_edge_cases() {
    // Idempotence across mixed credentials, Bidi, C0/DEL/C1 controls, and Unicode whitespace.
    let hostile = "  http://alice:p\u{202E}w@127.0.0.1:7890\r\n\x07\x1b[31m\u{00A0}中😀\u{FEFF}  ";
    let once_display = sanitize_proxy_display_text(hostile, 128);
    assert_eq!(sanitize_proxy_display_text(&once_display, 128), once_display);
    assert!(!once_display.chars().any(char::is_control));

    let once_masked = mask_proxy_credentials(hostile);
    assert_eq!(mask_proxy_credentials(&once_masked), once_masked);
    assert!(!once_masked.contains("alice"));
    assert!(once_masked.contains("http://***@127.0.0.1:7890"));

    let once_err = sanitize_proxy_error(hostile, PROXY_ERROR_MAX_CHARS);
    assert_eq!(sanitize_proxy_error(&once_err, PROXY_ERROR_MAX_CHARS), once_err);
    assert!(!once_err.contains("alice"));
    assert!(once_err.contains("http://***@127.0.0.1:7890"));

    // Exact PROXY_ERROR_MAX_CHARS vs +1 boundaries for ASCII, CJK, and 4-byte emoji.
    for scalar in ['a', '中', '🔒'] {
        let exact = std::iter::repeat_n(scalar, PROXY_ERROR_MAX_CHARS).collect::<String>();
        let mut exact_with_noise = exact.clone();
        exact_with_noise.push_str("  \r\n\t\x00\x07\x7f\u{0085}");
        exact_with_noise.extend(ALL_17_BIDI_CHARS);
        assert_eq!(sanitize_proxy_error(&exact_with_noise, PROXY_ERROR_MAX_CHARS), exact);

        let over = std::iter::repeat_n(scalar, PROXY_ERROR_MAX_CHARS + 1).collect::<String>();
        let bounded = sanitize_proxy_error(&over, PROXY_ERROR_MAX_CHARS);
        assert_eq!(bounded.chars().count(), PROXY_ERROR_MAX_CHARS);
        assert!(bounded.ends_with('…'));
        assert!(!bounded.ends_with(" …"));
    }

    // Degenerate caps and empty/invisible inputs.
    assert_eq!(sanitize_proxy_error("http://u:p@127.0.0.1:7890", 0), "");
    assert_eq!(sanitize_proxy_error("http://u:p@127.0.0.1:7890", 1), "…");
    assert_eq!(sanitize_proxy_error("\u{202E}\r\n\x00", PROXY_ERROR_MAX_CHARS), "");

    // Empty username, empty password, wrapped punctuation, and mixed email + proxy URLs.
    assert_eq!(
        mask_proxy_credentials("http://user:@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("http://:secret@127.0.0.1:7890"),
        "http://***@127.0.0.1:7890"
    );
    assert_eq!(
        mask_proxy_credentials("[http://alice:pw@127.0.0.1:7890] <https://bob:pw2@127.0.0.1:8080>"),
        "[http://***@127.0.0.1:7890] <https://***@127.0.0.1:8080>"
    );
    assert_eq!(
        mask_proxy_credentials("contact ops@example.com via socks5://u:p@127.0.0.1:1080"),
        "contact ops@example.com via socks5://***@127.0.0.1:1080"
    );
    assert_eq!(
        mask_proxy_credentials("\"http://alice:pw@127.0.0.1:7890"),
        "\"http://***@127.0.0.1:7890"
    );
}
