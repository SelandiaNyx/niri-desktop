//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v23 offline utilities (`fletcher`, `ieee16`, `q16`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-text echo, non-ASCII whitespace non-panic
//! behavior, and `validate_single_language_copy` purity under `UiLocale::ZhCn` and `EnUs`.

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
    assert!(eval.color.is_none(), "offline v23 tool '{query}' must not emit a color swatch");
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
fn omniray_v23_fletcher_computes_f16_f32_bsd16_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden_sub) in [
        ("fletcher abcde", "0xC8F0", "Fletcher-16 0xC8F0 · Fletcher-32 0xF04FC729 · BSD-16 0x10C2 · 5 B", "abcde"),
        ("FLETCHER 你好", "0x4F8C", "Fletcher-16 0x4F8C · Fletcher-32 0xC295612B · BSD-16 0xB16F · 6 B", "你好"),
        ("fletcher Wikipedia", "0xEE9A", "Fletcher-16 0xEE9A · Fletcher-32 0xB7DDA1F8 · BSD-16 0x3DC8 · 9 B", "Wikipedia"),
        ("fletcher hello", "0x2D16", "Fletcher-16 0x2D16 · Fletcher-32 0x0981D243 · BSD-16 0x20D3 · 5 B", "hello"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong fletcher output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong fletcher subtitle for '{q}'");
            assert!(!eval.subtitle.contains(forbidden_sub), "fletcher subtitle echoed '{forbidden_sub}' for '{q}'");
        }
    }
    for secret_eval in [assert_calc_top(&model, "fletcher secret-token"), assert_eq_mode_calc_top(&model, "fletcher secret-token")] {
        assert!(!secret_eval.primary_output.contains("secret-token"));
        assert!(!secret_eval.subtitle.contains("secret-token"));
    }
}

#[test]
fn omniray_v23_ieee16_inspects_half_floats_and_hex_bidirectionally() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("ieee16 0.0", "0x0000", "IEEE-754 f16 · zero · sign + · exp 0 (unbiased n/a) · mant 0x000 · 0x0000"),
        ("ieee16 -0.0", "0x8000", "IEEE-754 f16 · zero · sign - · exp 0 (unbiased n/a) · mant 0x000 · 0x8000"),
        ("ieee16 1.0", "0x3C00", "IEEE-754 f16 · normal · sign + · exp 15 (unbiased 0) · mant 0x000 · 0x3C00"),
        ("ieee16 -2.5", "0xC100", "IEEE-754 f16 · normal · sign - · exp 16 (unbiased 1) · mant 0x100 · 0xC100"),
        ("ieee16 65504", "0x7BFF", "IEEE-754 f16 · normal · sign + · exp 30 (unbiased 15) · mant 0x3FF · 0x7BFF"),
        ("ieee16 inf", "0x7C00", "IEEE-754 f16 · +Inf · sign + · exp 31 (unbiased n/a) · mant 0x000 · 0x7C00"),
        ("ieee16 -inf", "0xFC00", "IEEE-754 f16 · -Inf · sign - · exp 31 (unbiased n/a) · mant 0x000 · 0xFC00"),
        ("ieee16 nan", "0x7E00", "IEEE-754 f16 · NaN · sign + · exp 31 (unbiased n/a) · mant 0x200 · 0x7E00"),
        ("IEEE16 0X3c_00", "1.0", "IEEE-754 f16 · normal · sign + · exp 15 (unbiased 0) · mant 0x000 · 0x3C00"),
        ("ieee16 0x0001", "5.960464e-8", "IEEE-754 f16 · subnormal · sign + · exp 0 (unbiased -14) · mant 0x001 · 0x0001"),
        ("ieee16 0x0400", "6.103516e-5", "IEEE-754 f16 · normal · sign + · exp 1 (unbiased -14) · mant 0x000 · 0x0400"),
        ("ieee16 0x7E00", "NaN", "IEEE-754 f16 · NaN · sign + · exp 31 (unbiased n/a) · mant 0x200 · 0x7E00"),
        ("ieee16 0xFC00", "-Inf", "IEEE-754 f16 · -Inf · sign - · exp 31 (unbiased n/a) · mant 0x000 · 0xFC00"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ieee16 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong ieee16 subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v23_q16_converts_signed_fixed_point_bidirectionally() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("q16 0.0", "0x00000000", "Q16.16 · dec 0.0 · raw 0 · hex 0x00000000 · err 0"),
        ("q16 -0.0", "0x00000000", "Q16.16 · dec 0.0 · raw 0 · hex 0x00000000 · err 0"),
        ("q16 1.5", "0x00018000", "Q16.16 · dec 1.5 · raw 98304 · hex 0x00018000 · err 0"),
        ("q16 -2.25", "0xFFFDC000", "Q16.16 · dec -2.25 · raw -147456 · hex 0xFFFDC000 · err 0"),
        ("q16 3.14159", "0x0003243F", "Q16.16 · dec 3.1415863037109375 · raw 205887 · hex 0x0003243F · err -3.70e-6"),
        ("q16 0.1", "0x0000199A", "Q16.16 · dec 0.100006103515625 · raw 6554 · hex 0x0000199A · err +6.10e-6"),
        ("q16 32767.9999847", "0x7FFFFFFF", "Q16.16 · dec 32767.99998474121 · raw 2147483647 · hex 0x7FFFFFFF · err +4.12e-8"),
        ("q16 -32768.0", "0x80000000", "Q16.16 · dec -32768.0 · raw -2147483648 · hex 0x80000000 · err 0"),
        ("Q16 0X0001_8000", "1.5", "Q16.16 · dec 1.5 · raw 98304 · hex 0x00018000 · err 0"),
        ("q16 0xFFFF_0000", "-1.0", "Q16.16 · dec -1.0 · raw -65536 · hex 0xFFFF0000 · err 0"),
        ("q16 0x7FFF_FFFF", "32767.99998474121", "Q16.16 · dec 32767.99998474121 · raw 2147483647 · hex 0x7FFFFFFF · err 0"),
        ("q16 0x8000_0000", "-32768.0", "Q16.16 · dec -32768.0 · raw -2147483648 · hex 0x80000000 · err 0"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong q16 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong q16 subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v23_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("fletcher", "fletcher", "checksum"),
        mk_test_desktop_app("ieee16", "ieee16", "float16"),
        mk_test_desktop_app("q16", "q16", "fixed"),
    ]);
    for bare in ["fletcher", "fletcher   ", "FLETCHER", "ieee16", "ieee16   ", "IEEE16", "q16", "q16   ", "Q16"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["fletcher", "ieee16", "q16"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("fletcher abcde", "0xC8F0"),
        ("ieee16 1.0", "0x3C00"),
        ("ieee16 0x3c_00", "1.0"),
        ("q16 1.5", "0x00018000"),
        ("q16 0xFFFF_0000", "-1.0"),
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
fn omniray_v23_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("fletcher\u{3000}Wikipedia", "0xEE9A"), ("fletcher\u{00A0}hello", "0x2D16"),
        ("ieee16\u{3000}1.0", "0x3C00"), ("ieee16\u{00A0}0x3c_00", "1.0"),
        ("q16\u{3000}1.5", "0x00018000"), ("q16\u{00A0}0xFFFF_0000", "-1.0"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "fletcher\u{3000}", "ieee16\u{00A0}", "q16\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v23_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let big_num = "1".repeat(65);
    let oversized = [
        format!("fletcher {big_text}"),
        format!("ieee16 {big_text}"), format!("ieee16 0x{big_text}"), format!("ieee16 {big_num}"),
        format!("q16 {big_text}"), format!("q16 0x{big_text}"), format!("q16 {big_num}"),
    ];
    for bad_q in [
        "fletcher", "fletcher   ", "fletcher \t ",
        "fletcher \u{202E}secret", "fletcher foo\u{200B}bar", "fletcher foo\x1bbar",
        "fletcher \u{FEFF}hello", "fletcher \u{061C}abc", "fletcher hello\x07", "fletcher hello\u{0000}",
        "ieee16", "ieee16   ", "ieee16 0x", "ieee16 0x3C", "ieee16 0x3C000", "ieee16 0xZZZZ",
        "ieee16 abc", "ieee16 1.2.3", "ieee16 \u{202E}1.0", "ieee16 1.0\u{200B}",
        "ieee16 1.0\x1b", "ieee16 \u{061C}0x3C00", "ieee16 0x3C00\u{0000}",
        "q16", "q16   ", "q16 nan", "q16 NaN", "q16 inf", "q16 -inf", "q16 +inf",
        "q16 32768.0", "q16 -32768.5", "q16 99999", "q16 0x", "q16 0x1234",
        "q16 0x123456789", "q16 0xZZZZ0000", "q16 abc", "q16 1.2.3",
        "q16 \u{202E}1.5", "q16 1.5\u{200B}", "q16 1.5\x1b", "q16 \u{FEFF}1.5", "q16 0x00018000\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v23 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v23 query must not emit Calc");
    }
}

#[test]
fn omniray_v23_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "fletcher abcde", "FLETCHER 你好", "fletcher Wikipedia", "fletcher hello",
        "ieee16 0.0", "ieee16 -0.0", "ieee16 1.0", "ieee16 -2.5", "ieee16 65504",
        "ieee16 inf", "ieee16 -inf", "ieee16 nan", "IEEE16 0X3c_00",
        "ieee16 0x0001", "ieee16 0x0400", "ieee16 0x7E00", "ieee16 0xFC00",
        "q16 0.0", "q16 -0.0", "q16 1.5", "q16 -2.25", "q16 3.14159", "q16 0.1",
        "q16 32767.9999847", "q16 -32768.0", "Q16 0X0001_8000", "q16 0xFFFF_0000",
        "q16 0x7FFF_FFFF", "q16 0x8000_0000",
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
