//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v21 offline wire-codec utilities (`b64u`, `varint`, `ipint`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v20.rs` to stay within file-size
//! limits. Verifies exact `OmniEvalResult` outputs, zero raw-text echo, non-ASCII whitespace
//! (`\u{3000}`, `\u{00A0}`) non-panic behavior, and `validate_single_language_copy` purity under
//! both `UiLocale::ZhCn` and `UiLocale::EnUs`.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(),
        name_zh: None, generic_name: None, comment_en: None, comment_zh: None,
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(), exec_argv: vec![id.to_string()],
        working_dir: None, terminal: false,
        categories: vec!["System".to_string()], keywords: vec![keyword.to_string()],
        startup_wm_class: None, prefers_dgpu: false,
    }
}

fn mk_test_shell_model(apps: Vec<DesktopAppEntry>) -> ShellModel {
    let store = match StateStore::open_in_memory() {
        Ok(store) => store,
        Err(err) => panic!("failed to open in-memory StateStore: {err}"),
    };
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = apps;
    model
}

fn assert_eval_valid(query: &str, eval: &OmniEvalResult) {
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v21 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(!text.chars().any(is_bidi_or_invisible_format), "{field} leaked Bidi char for '{query}'");
    }
}

fn assert_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert_eval_valid(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else {
        panic!("expected Calc for '{eq_q}', got {eq_hits:?}");
    };
    assert_eval_valid(&eq_q, eval);
    eval.clone()
}

fn assert_no_calc_in_apps_or_eq(model: &ShellModel, query: &str, reason: &str) {
    let app_hits = build_omni_items(model, OmniMode::Apps, query);
    assert!(!app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "{reason} (Apps) for '{query:?}': {app_hits:?}");
    let eq_q = format!("={query}");
    let calc_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    assert!(!calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "{reason} (Calc) for '{eq_q:?}': {calc_hits:?}");
}

#[test]
fn omniray_v21_b64u_encodes_url_safe_and_decodes_canonically_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden_sub) in [
        ("b64u enc secret-token", "c2VjcmV0LXRva2Vu", "RFC 4648 §5 unpadded · 12 B · 12 chars", "secret-token"),
        ("b64u enc 你好", "5L2g5aW9", "RFC 4648 §5 unpadded · 6 B · 2 chars", "你好"),
        ("b64u enc >?>", "Pj8-", "RFC 4648 §5 unpadded · 3 B · 3 chars", ">?>"),
        ("b64u enc >??", "Pj8_", "RFC 4648 §5 unpadded · 3 B · 3 chars", ">??"),
        ("b64u dec aGVsbG8", "hello", "Base64url decoded · RFC 4648 §5 unpadded · 5 B", "hello"),
        ("b64u dec aGVsbG8=", "hello", "Base64url decoded · RFC 4648 §5 padded · 5 B", "aGVsbG8="),
        ("b64u dec Pj8-Pw==", ">?>?", "Base64url decoded · RFC 4648 §5 padded · 4 B", "Pj8-Pw=="),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b64u output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b64u subtitle for '{q}'");
            assert!(!eval.subtitle.contains(forbidden_sub), "b64u subtitle echoed '{forbidden_sub}' for '{q}'");
        }
    }
    let secret_eval = assert_calc_top(&model, "b64u enc secret-token");
    assert!(!secret_eval.primary_output.contains("secret-token"));
    assert!(!secret_eval.subtitle.contains("secret-token"));
}

#[test]
fn omniray_v21_varint_encodes_unsigned_zigzag_and_decodes_hex() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("varint 0", "0x00", "ULEB128 · 0 · 1 B · ZigZag 0x00 (1 B)"),
        ("varint 150", "0x96 01", "ULEB128 · 150 · 2 B · ZigZag 0xAC 02 (2 B)"),
        ("varint -1", "0x01", "ZigZag LEB128 · i64 -1 · u64 1 · 1 B"),
        ("varint 9223372036854775807", "0xFF FF FF FF FF FF FF FF 7F", "ULEB128 · 9223372036854775807 · 9 B · ZigZag 0xFE FF FF FF FF FF FF FF FF 01 (10 B)"),
        ("varint 18446744073709551615", "0xFF FF FF FF FF FF FF FF FF 01", "ULEB128 · 18446744073709551615 · 10 B · ZigZag out of i64 range"),
        ("varint -9223372036854775808", "0xFF FF FF FF FF FF FF FF FF 01", "ZigZag LEB128 · i64 -9223372036854775808 · u64 18446744073709551615 · 10 B"),
        ("varint 0x96 01", "150", "ULEB128 decoded · ZigZag i64 75 · 2 B · 0x96 01"),
        ("varint 0Xac_02", "300", "ULEB128 decoded · ZigZag i64 150 · 2 B · 0xAC 02"),
        ("varint 0xFF FF FF FF FF FF FF FF FF 01", "18446744073709551615", "ULEB128 decoded · ZigZag i64 -9223372036854775808 · 10 B · 0xFF FF FF FF FF FF FF FF FF 01"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong varint output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong varint subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v21_ipint_converts_between_dotted_quad_u32_and_hex() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("ipint 127.0.0.1", "2130706433", "IPv4 127.0.0.1 · 0x7F000001 · 01111111.00000000.00000000.00000001 · ::ffff:127.0.0.1"),
        ("ipint 2130706433", "127.0.0.1", "u32 2130706433 · 0x7F000001 · 01111111.00000000.00000000.00000001 · ::ffff:127.0.0.1"),
        ("ipint 0x7F_00_00_01", "127.0.0.1", "u32 2130706433 · 0x7F000001 · 01111111.00000000.00000000.00000001 · ::ffff:127.0.0.1"),
        ("ipint 192.168.1.1", "3232235777", "IPv4 192.168.1.1 · 0xC0A80101 · 11000000.10101000.00000001.00000001 · ::ffff:192.168.1.1"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ipint output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong ipint subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v21_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("b64u", "b64u", "base64url"),
        mk_test_desktop_app("varint", "varint", "leb128"),
        mk_test_desktop_app("ipint", "ipint", "ipv4"),
    ]);

    for bare in ["b64u", "b64u   ", "varint", "varint   ", "ipint", "ipint   "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in ["b64u", "varint", "ipint"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }

    for (q, want_out) in [
        ("b64u enc >?>", "Pj8-"), ("b64u dec aGVsbG8=", "hello"),
        ("varint 150", "0x96 01"), ("varint 0x96 01", "150"), ("ipint 127.0.0.1", "2130706433"),
    ] {
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out);
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(!clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "clipboard leaked Calc for '{q}'");
        for prefix in [">", ":", ";", ".", "!"] {
            let prefixed = format!("{prefix}{q}");
            let hits = build_omni_items(&model, OmniMode::Apps, &prefixed);
            assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "prefix '{prefix}' leaked Calc for '{prefixed}'");
        }
    }
}

#[test]
fn omniray_v21_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("b64u\u{3000}enc secret-token", "c2VjcmV0LXRva2Vu"), ("b64u\u{00A0}dec aGVsbG8", "hello"),
        ("varint\u{3000}150", "0x96 01"), ("varint\u{00A0}0x96 01", "150"),
        ("ipint\u{3000}127.0.0.1", "2130706433"), ("ipint\u{00A0}0x7F_00_00_01", "127.0.0.1"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }

    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "b64u\u{3000}", "varint\u{00A0}", "ipint\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }

    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v21_rejects_malformed_truncated_overflow_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("b64u enc {big_text}"), format!("b64u dec {big_text}"),
        format!("varint 0x{big_text}"), format!("ipint {big_text}"),
    ];

    for bad_q in [
        "b64u", "b64u   ", "b64u enc", "b64u dec",
        "b64u dec Pj8+", "b64u dec Pj8/", "b64u dec aGVsbG8==", "b64u dec aGVsbG9",
        "b64u dec _w", "b64u dec a=",
        "varint", "varint   ", "varint +", "varint -",
        "varint 0x", "varint 0xABC", "varint 0x80", "varint 0x96 81", "varint 0x00 01",
        "varint 0xFF FF FF FF FF FF FF FF FF 02",
        "varint 0x80 80 80 80 80 80 80 80 80 80 01",
        "varint 18446744073709551616", "varint -9223372036854775809",
        "ipint", "ipint   ", "ipint 256.0.0.1", "ipint 127.0.1",
        "ipint 4294967296", "ipint 0x100000000", "ipint -1",
        "b64u enc \u{202E}secret", "b64u enc foo\u{200B}bar", "b64u enc foo\x1bbar",
        "b64u dec \u{FEFF}aGVsbG8", "varint \u{061C}150", "varint 150\x07",
        "ipint \u{202E}127.0.0.1", "ipint 127.0.0.1\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v21 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v21 query must not emit Calc");
    }
}

#[test]
fn omniray_v21_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "b64u enc secret-token", "b64u enc 你好", "b64u enc >?>", "b64u enc >??",
        "b64u dec aGVsbG8", "b64u dec aGVsbG8=",
        "varint 0", "varint 150", "varint -1", "varint 18446744073709551615", "varint 0x96 01",
        "ipint 127.0.0.1", "ipint 2130706433", "ipint 0x7F_00_00_01",
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        model.snapshot.locale = loc;
        for q in queries {
            let eval = assert_calc_top(&model, q);
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &eval.primary_output), Ok(()),
                "primary_output failed EnUs purity under {loc:?} for '{q}': {:?}", eval.primary_output
            );
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &eval.subtitle), Ok(()),
                "subtitle failed EnUs purity under {loc:?} for '{q}': {:?}", eval.subtitle
            );
        }
    }
}
