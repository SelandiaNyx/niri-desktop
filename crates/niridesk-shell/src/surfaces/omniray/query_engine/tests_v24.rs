//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v24 offline utilities (`crc8`, `gray`, `xxh32`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-text echo, non-ASCII whitespace non-panic
//! behavior, and `validate_single_language_copy` purity under `UiLocale::ZhCn` and `EnUs`.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `hash_bit_tools::MAX_GRAY_INPUT_BYTES` (128) + 1.
const OVERSIZED_GRAY_LEN: usize = 129;

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(), name_zh: None, generic_name: None, comment_en: None,
        comment_zh: None, icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(), exec_argv: vec![id.to_string()], working_dir: None,
        terminal: false, categories: vec!["System".to_string()],
        keywords: vec![keyword.to_string()], startup_wm_class: None, prefers_dgpu: false,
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
    assert!(!eval.primary_output.is_empty() && !eval.subtitle.is_empty(), "empty output for '{query}'");
    assert!(eval.color.is_none(), "offline v24 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(!text.chars().any(is_bidi_or_invisible_format), "{field} leaked Bidi char for '{query}'");
    }
}

fn assert_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else { panic!("expected Calc for '{query}', got {hits:?}"); };
    assert_eval_valid(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else { panic!("expected Calc for '{eq_q}', got {eq_hits:?}"); };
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
fn omniray_v24_crc8_computes_smbus_maxim_autosar_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden_sub) in [
        ("crc8 abc", "0x5F", "CRC-8 · SMBus 0x5F · MAXIM 0x42 · AUTOSAR 0x41 · 3 B", "abc"),
        ("crc8 hello", "0x92", "CRC-8 · SMBus 0x92 · MAXIM 0x13 · AUTOSAR 0xCD · 5 B", "hello"),
        ("crc8 123456789", "0xF4", "CRC-8 · SMBus 0xF4 · MAXIM 0xA1 · AUTOSAR 0xDF · 9 B", "123456789"),
        ("CRC8 你好", "0xA2", "CRC-8 · SMBus 0xA2 · MAXIM 0xD3 · AUTOSAR 0xBF · 6 B", "你好"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong crc8 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong crc8 subtitle for '{q}'");
            assert!(!eval.subtitle.contains(forbidden_sub), "crc8 subtitle echoed '{forbidden_sub}' for '{q}'");
        }
    }
    for secret_eval in [assert_calc_top(&model, "crc8 secret-token"), assert_eq_mode_calc_top(&model, "crc8 secret-token")] {
        assert!(!secret_eval.primary_output.contains("secret-token"));
        assert!(!secret_eval.subtitle.contains("secret-token"));
    }
}

#[test]
fn omniray_v24_gray_converts_dec_hex_bin_with_u64_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("gray 0", "0", "Gray · enc 0 (0x0 / 0b0) · dec 0 (0x0 / 0b0)"),
        ("gray 1", "1", "Gray · enc 1 (0x1 / 0b1) · dec 1 (0x1 / 0b1)"),
        ("gray 10", "15", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("GRAY 1_0", "15", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("gray 0xFF", "0x80", "Gray · enc 128 (0x80 / 0b10000000) · dec 170 (0xAA / 0b10101010)"),
        ("gray 0X00ff", "0x80", "Gray · enc 128 (0x80 / 0b10000000) · dec 170 (0xAA / 0b10101010)"),
        ("gray 0b1010", "0b1111", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("gray 0B0000_1010", "0b1111", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("gray 18446744073709551615", "9223372036854775808",
            "Gray · enc 9223372036854775808 (0x8000000000000000 / 0b1000000000000000000000000000000000000000000000000000000000000000) · dec 12297829382473034410 (0xAAAAAAAAAAAAAAAA / 0b1010101010101010101010101010101010101010101010101010101010101010)"),
        ("gray 0xFFFF_FFFF_FFFF_FFFF", "0x8000000000000000",
            "Gray · enc 9223372036854775808 (0x8000000000000000 / 0b1000000000000000000000000000000000000000000000000000000000000000) · dec 12297829382473034410 (0xAAAAAAAAAAAAAAAA / 0b1010101010101010101010101010101010101010101010101010101010101010)"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong gray output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong gray subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v24_xxh32_computes_xxhash32_and_murmur3_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden_sub) in [
        ("xxh32 a", "0x550D7456", "XXH32 0x550D7456 · Murmur3-32 0x3C2569B2 · seed 0 · 1 B", " a"),
        ("xxh32 abc", "0x32D153FF", "XXH32 0x32D153FF · Murmur3-32 0xB3DD93FA · seed 0 · 3 B", "abc"),
        ("xxh32 123456789", "0x937BAD67", "XXH32 0x937BAD67 · Murmur3-32 0xB4FEF382 · seed 0 · 9 B", "123456789"),
        ("XXH32 你好", "0x6C96A25E", "XXH32 0x6C96A25E · Murmur3-32 0x141BAA24 · seed 0 · 6 B", "你好"),
        ("xxh32 0123456789abcdef", "0xC2C45B69", "XXH32 0xC2C45B69 · Murmur3-32 0x36C7E0DF · seed 0 · 16 B", "0123456789abcdef"),
        ("xxh32 0123456789abcdefg", "0xCC79B217", "XXH32 0xCC79B217 · Murmur3-32 0xE2AD6669 · seed 0 · 17 B", "0123456789abcdefg"),
        ("xxh32 The quick brown fox jumps over the lazy dog", "0xE85EA4DE", "XXH32 0xE85EA4DE · Murmur3-32 0x2E4FF723 · seed 0 · 43 B", "quick brown fox"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong xxh32 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong xxh32 subtitle for '{q}'");
            assert!(!eval.subtitle.contains(forbidden_sub), "xxh32 subtitle echoed '{forbidden_sub}' for '{q}'");
        }
    }
    for secret_eval in [assert_calc_top(&model, "xxh32 secret-token"), assert_eq_mode_calc_top(&model, "xxh32 secret-token")] {
        assert!(!secret_eval.primary_output.contains("secret-token"));
        assert!(!secret_eval.subtitle.contains("secret-token"));
    }
}

#[test]
fn omniray_v24_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("crc8", "crc8", "checksum"),
        mk_test_desktop_app("gray", "gray", "binary"),
        mk_test_desktop_app("xxh32", "xxh32", "hash"),
    ]);
    for bare in ["crc8", "crc8   ", "CRC8", "gray", "gray   ", "GRAY", "xxh32", "xxh32   ", "XXH32"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["crc8", "gray", "xxh32"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("crc8 123456789", "0xF4"), ("gray 10", "15"), ("gray 0xFF", "0x80"),
        ("gray 0b1010", "0b1111"), ("xxh32 abc", "0x32D153FF"),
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
fn omniray_v24_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("crc8\u{3000}hello", "0x92"), ("crc8\u{00A0}123456789", "0xF4"),
        ("gray\u{3000}10", "15"), ("gray\u{00A0}0xFF", "0x80"),
        ("xxh32\u{3000}a", "0x550D7456"), ("xxh32\u{00A0}abc", "0x32D153FF"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "crc8\u{3000}", "gray\u{00A0}", "xxh32\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v24_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let big_gray = "1".repeat(OVERSIZED_GRAY_LEN);
    let oversized = [
        format!("crc8 {big_text}"),
        format!("gray {big_text}"), format!("gray {big_gray}"),
        format!("gray 0x{big_gray}"), format!("gray 0b{big_gray}"),
        format!("xxh32 {big_text}"),
    ];
    for bad_q in [
        "crc8", "crc8   ", "crc8 \t ",
        "crc8 \u{202E}secret", "crc8 foo\u{200B}bar", "crc8 foo\x1bbar",
        "crc8 \u{FEFF}hello", "crc8 \u{061C}abc", "crc8 hello\x07", "crc8 hello\u{0000}",
        "gray", "gray   ", "gray -1", "gray +1", "gray _", "gray 0x", "gray 0x_",
        "gray 0b", "gray 0b_", "gray 0b2", "gray 0xGG", "gray 1 2", "gray abc",
        "gray 18446744073709551616", "gray 0x1_0000_0000_0000_0000",
        "gray \u{202E}10", "gray 10\u{200B}", "gray 10\x1b", "gray \u{061C}0xFF", "gray 0b10\u{0000}",
        "xxh32", "xxh32   ", "xxh32 \t ",
        "xxh32 \u{202E}secret", "xxh32 foo\u{200B}bar", "xxh32 foo\x1bbar",
        "xxh32 \u{FEFF}hello", "xxh32 \u{061C}abc", "xxh32 hello\x07", "xxh32 hello\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v24 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v24 query must not emit Calc");
    }
}

#[test]
fn omniray_v24_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "crc8 abc", "crc8 hello", "crc8 123456789", "CRC8 你好",
        "gray 0", "gray 1", "gray 10", "GRAY 1_0", "gray 0xFF", "gray 0X00ff",
        "gray 0b1010", "gray 0B0000_1010", "gray 18446744073709551615",
        "gray 0xFFFF_FFFF_FFFF_FFFF",
        "xxh32 a", "xxh32 abc", "xxh32 123456789", "XXH32 你好",
        "xxh32 0123456789abcdef", "xxh32 0123456789abcdefg",
        "xxh32 The quick brown fox jumps over the lazy dog",
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        model.snapshot.locale = loc;
        for q in queries {
            let eval = assert_calc_top(&model, q);
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &eval.primary_output), Ok(()),
                "primary_output failed EnUs purity under {loc:?} for '{q}': {:?}", eval.primary_output);
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &eval.subtitle), Ok(()),
                "subtitle failed EnUs purity under {loc:?} for '{q}': {:?}", eval.subtitle);
        }
    }
}
