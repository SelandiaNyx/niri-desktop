//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v25 offline utilities (`siphash`, `bcd`, `luhn`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-text echo, non-ASCII whitespace non-panic
//! behavior, and `validate_single_language_copy` purity under `UiLocale::ZhCn` and `EnUs`.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `sip_bcd_luhn_tools` max decimal digits / hex nibbles (16) + 1.
const OVERSIZED_BCD_DIGITS: usize = 17;
// Matches `sip_bcd_luhn_tools` max Luhn digit count (64) + 1.
const OVERSIZED_LUHN_DIGITS: usize = 65;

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
    assert!(eval.color.is_none(), "offline v25 tool '{query}' must not emit a color swatch");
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
fn omniray_v25_siphash_computes_24_and_13_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden_sub) in [
        ("siphash abc", "0x3FC884964770EEDE",
            "SipHash-2-4 0x3FC884964770EEDE · SipHash-1-3 0xC03BC3A0042630F2 · key 0 · 3 B", "abc"),
        ("siphash hello", "0x8CC15D5DB2F752B9",
            "SipHash-2-4 0x8CC15D5DB2F752B9 · SipHash-1-3 0xE2E77B41CB4E1F9E · key 0 · 5 B", "hello"),
        ("siphash 123456789", "0x089CCD4F7D5A19FF",
            "SipHash-2-4 0x089CCD4F7D5A19FF · SipHash-1-3 0x0FBC0F0007965FCF · key 0 · 9 B", "123456789"),
        ("SIPHASH 你好", "0xAE86B6AACBE74799",
            "SipHash-2-4 0xAE86B6AACBE74799 · SipHash-1-3 0x7C4FF3A758AB9A67 · key 0 · 6 B", "你好"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong siphash output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong siphash subtitle for '{q}'");
            assert!(!eval.primary_output.contains(forbidden_sub), "siphash output echoed '{forbidden_sub}' for '{q}'");
            assert!(!eval.subtitle.contains(forbidden_sub), "siphash subtitle echoed '{forbidden_sub}' for '{q}'");
        }
    }
    for secret_eval in [assert_calc_top(&model, "siphash secret-token"), assert_eq_mode_calc_top(&model, "siphash secret-token")] {
        assert!(!secret_eval.primary_output.contains("secret-token"));
        assert!(!secret_eval.subtitle.contains("secret-token"));
    }
}

#[test]
fn omniray_v25_bcd_converts_dec_and_hex_with_boundaries() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("bcd 0", "0x00", "BCD enc · dec 0 · hex 0x00 · 1 B"),
        ("bcd 123", "0x0123", "BCD enc · dec 123 · hex 0x0123 · 2 B"),
        ("BCD 1_234", "0x1234", "BCD enc · dec 1234 · hex 0x1234 · 2 B"),
        ("bcd 9_999_999_999_999_999", "0x9999999999999999",
            "BCD enc · dec 9999999999999999 · hex 0x9999999999999999 · 8 B"),
        ("bcd 0x00", "0", "BCD dec · dec 0 · hex 0x00 · 1 B"),
        ("bcd 0x001234", "1234", "BCD dec · dec 1234 · hex 0x1234 · 2 B"),
        ("bcd 0x1234", "1234", "BCD dec · dec 1234 · hex 0x1234 · 2 B"),
        ("bcd 0x9999_9999_9999_9999", "9999999999999999",
            "BCD dec · dec 9999999999999999 · hex 0x9999999999999999 · 8 B"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong bcd output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong bcd subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v25_luhn_validates_and_checks_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("luhn 79927398713", "VALID", "Luhn · VALID · 11 digits · next 8 · expected 3",
            &["79927398713", "7992", "7398"][..]),
        ("luhn 7992 7398 714", "INVALID", "Luhn · INVALID · 11 digits · next 6 · expected 3",
            &["7992 7398 714", "7992", "7398"][..]),
        ("LUHN 7992739871", "INVALID", "Luhn · INVALID · 10 digits · next 3 · expected 5",
            &["7992739871", "7992", "7398"][..]),
        ("luhn 0", "VALID", "Luhn · VALID · 1 digits · next 0 · expected 0", &[][..]),
        ("luhn 4532-0151-1283-0366", "VALID", "Luhn · VALID · 16 digits · next 5 · expected 6",
            &["4532-0151-1283-0366", "4532015112830366", "4532", "0151", "1283", "0366"][..]),
        ("luhn 4111 1111 1111 1111", "VALID", "Luhn · VALID · 16 digits · next 3 · expected 1",
            &["4111 1111 1111 1111", "4111", "1111"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong luhn output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong luhn subtitle for '{q}'");
            for needle in forbidden {
                assert!(!eval.primary_output.contains(needle), "luhn output echoed '{needle}' for '{q}'");
                assert!(!eval.subtitle.contains(needle), "luhn subtitle echoed '{needle}' for '{q}'");
            }
        }
    }
}

#[test]
fn omniray_v25_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("siphash", "siphash", "hash"),
        mk_test_desktop_app("bcd", "bcd", "binary"),
        mk_test_desktop_app("luhn", "luhn", "checksum"),
    ]);
    for bare in ["siphash", "siphash   ", "SIPHASH", "bcd", "bcd   ", "BCD", "luhn", "luhn   ", "LUHN"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["siphash", "bcd", "luhn"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("siphash abc", "0x3FC884964770EEDE"),
        ("bcd 123", "0x0123"),
        ("bcd 0x001234", "1234"),
        ("luhn 79927398713", "VALID"),
        ("luhn 7992 7398 714", "INVALID"),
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
fn omniray_v25_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("siphash\u{3000}hello", "0x8CC15D5DB2F752B9"),
        ("siphash\u{00A0}abc", "0x3FC884964770EEDE"),
        ("bcd\u{3000}123", "0x0123"),
        ("bcd\u{00A0}0x001234", "1234"),
        ("luhn\u{3000}79927398713", "VALID"),
        ("luhn\u{00A0}7992 7398 714", "INVALID"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "siphash\u{3000}", "bcd\u{00A0}", "luhn\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v25_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let big_bcd_dec = "9".repeat(OVERSIZED_BCD_DIGITS);
    let big_bcd_hex = "9".repeat(OVERSIZED_BCD_DIGITS + 1);
    let big_luhn = "1".repeat(OVERSIZED_LUHN_DIGITS);
    let big_luhn_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("siphash {big_text}"),
        format!("bcd {big_text}"), format!("bcd {big_bcd_dec}"), format!("bcd 0x{big_bcd_hex}"),
        format!("luhn {big_luhn}"), format!("luhn {big_luhn_max}"),
    ];
    for bad_q in [
        "siphash", "siphash   ", "siphash \t ",
        "siphash \u{202E}secret", "siphash foo\u{200B}bar", "siphash foo\x1bbar",
        "siphash \u{FEFF}hello", "siphash \u{061C}abc", "siphash hello\x07", "siphash hello\u{0000}",
        "bcd", "bcd   ", "bcd -1", "bcd +1", "bcd _", "bcd 0x", "bcd 0x_",
        "bcd 0x1A", "bcd 0xFF", "bcd 0x0G", "bcd 1 2", "bcd abc",
        "bcd \u{202E}123", "bcd 123\u{200B}", "bcd 123\x1b", "bcd \u{061C}0x1234", "bcd 0x12\u{0000}",
        "luhn", "luhn   ", "luhn ---", "luhn 1234a", "luhn 4532_0151",
        "luhn \u{202E}79927398713", "luhn 7992\u{200B}7398", "luhn 7992\x1b",
        "luhn \u{FEFF}79927398713", "luhn \u{061C}0", "luhn 0\x07", "luhn 0\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v25 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v25 query must not emit Calc");
    }
}

#[test]
fn omniray_v25_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "siphash abc", "siphash hello", "siphash 123456789", "SIPHASH 你好",
        "bcd 0", "bcd 123", "BCD 1_234", "bcd 9_999_999_999_999_999",
        "bcd 0x00", "bcd 0x001234", "bcd 0x1234", "bcd 0x9999_9999_9999_9999",
        "luhn 79927398713", "luhn 7992 7398 714", "LUHN 7992739871", "luhn 0",
        "luhn 4532-0151-1283-0366", "luhn 4111 1111 1111 1111",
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
