//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v22 offline checksum/float/mask utilities (`adler`, `ieee64`,
//! `mask6`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v21.rs` to stay within file-size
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
    assert!(eval.color.is_none(), "offline v22 tool '{query}' must not emit a color swatch");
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
fn omniray_v22_adler_computes_rfc1950_djb2_sdbm_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden_sub) in [
        (
            "adler Wikipedia",
            "0x11E60398",
            "Adler-32 0x11E60398 · DJB2 0x991022FC · SDBM 0x806820D7 · 9 B",
            "Wikipedia",
        ),
        (
            "ADLER 你好",
            "0x10450489",
            "Adler-32 0x10450489 · DJB2 0x296EEC2D · SDBM 0x6AB43EF6 · 6 B",
            "你好",
        ),
        (
            "adler hello",
            "0x062C0215",
            "Adler-32 0x062C0215 · DJB2 0x0F923099 · SDBM 0x28D19932 · 5 B",
            "hello",
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong adler output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong adler subtitle for '{q}'");
            assert!(!eval.subtitle.contains(forbidden_sub), "adler subtitle echoed '{forbidden_sub}' for '{q}'");
        }
    }
    for secret_eval in [
        assert_calc_top(&model, "adler secret-token"),
        assert_eq_mode_calc_top(&model, "adler secret-token"),
    ] {
        assert!(!secret_eval.primary_output.contains("secret-token"));
        assert!(!secret_eval.subtitle.contains("secret-token"));
    }
}

#[test]
fn omniray_v22_ieee64_inspects_floats_and_hex_bidirectionally() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("ieee64 0.0", "0x0000000000000000", "IEEE-754 f64 · zero · sign + · exp 0 (unbiased n/a) · mant 0x0000000000000 · 0x0000000000000000"),
        ("ieee64 -0.0", "0x8000000000000000", "IEEE-754 f64 · zero · sign - · exp 0 (unbiased n/a) · mant 0x0000000000000 · 0x8000000000000000"),
        ("ieee64 1.0", "0x3FF0000000000000", "IEEE-754 f64 · normal · sign + · exp 1023 (unbiased 0) · mant 0x0000000000000 · 0x3FF0000000000000"),
        ("ieee64 -2.5", "0xC004000000000000", "IEEE-754 f64 · normal · sign - · exp 1024 (unbiased 1) · mant 0x4000000000000 · 0xC004000000000000"),
        ("ieee64 inf", "0x7FF0000000000000", "IEEE-754 f64 · +Inf · sign + · exp 2047 (unbiased n/a) · mant 0x0000000000000 · 0x7FF0000000000000"),
        ("ieee64 -inf", "0xFFF0000000000000", "IEEE-754 f64 · -Inf · sign - · exp 2047 (unbiased n/a) · mant 0x0000000000000 · 0xFFF0000000000000"),
        ("ieee64 0x3FF0_0000_0000_0000", "1.0", "IEEE-754 f64 · normal · sign + · exp 1023 (unbiased 0) · mant 0x0000000000000 · 0x3FF0000000000000"),
        ("IEEE64 0Xc004_0000_0000_0000", "-2.5", "IEEE-754 f64 · normal · sign - · exp 1024 (unbiased 1) · mant 0x4000000000000 · 0xC004000000000000"),
        ("ieee64 0x0000000000000001", "4.940656e-324", "IEEE-754 f64 · subnormal · sign + · exp 0 (unbiased -1022) · mant 0x0000000000001 · 0x0000000000000001"),
        ("ieee64 0x7FF8000000000001", "NaN", "IEEE-754 f64 · NaN · sign + · exp 2047 (unbiased n/a) · mant 0x8000000000001 · 0x7FF8000000000001"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ieee64 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong ieee64 subtitle for '{q}'");
        }
    }
    for nan_eval in [assert_calc_top(&model, "ieee64 nan"), assert_eq_mode_calc_top(&model, "ieee64 nan")] {
        assert!(nan_eval.primary_output.starts_with("0x7FF8"), "unexpected nan bits: {}", nan_eval.primary_output);
        assert!(
            nan_eval.subtitle.contains("· NaN · sign + · exp 2047 (unbiased n/a)"),
            "unexpected nan subtitle: {}",
            nan_eval.subtitle
        );
    }
}

#[test]
fn omniray_v22_mask6_computes_canonical_masks_hostmasks_and_counts() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("mask6 /0", "::", "IPv6 /0 · hostmask ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff · /64 subnets: 2^64 · hosts: 2^128"),
        ("mask6 32", "ffff:ffff::", "IPv6 /32 · hostmask ::ffff:ffff:ffff:ffff:ffff:ffff · /64 subnets: 4294967296 (2^32) · hosts: 2^96"),
        ("mask6 /48", "ffff:ffff:ffff::", "IPv6 /48 · hostmask ::ffff:ffff:ffff:ffff:ffff · /64 subnets: 65536 (2^16) · hosts: 2^80"),
        ("mask6 /64", "ffff:ffff:ffff:ffff::", "IPv6 /64 · hostmask ::ffff:ffff:ffff:ffff · /64 subnets: 1 · hosts: 2^64"),
        ("mask6 80", "ffff:ffff:ffff:ffff:ffff::", "IPv6 /80 · hostmask ::ffff:ffff:ffff · /64 subnets: < 1 (/64) · hosts: 2^48"),
        ("mask6 /96", "ffff:ffff:ffff:ffff:ffff:ffff::", "IPv6 /96 · hostmask ::ffff:ffff · /64 subnets: < 1 (/64) · hosts: 4294967296 (2^32)"),
        ("mask6 /120", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ff00", "IPv6 /120 · hostmask ::ff · /64 subnets: < 1 (/64) · hosts: 256 (2^8)"),
        ("mask6 127", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffe", "IPv6 /127 · hostmask ::1 · /64 subnets: < 1 (/64) · hosts: 2 (2^1)"),
        ("MASK6 /128", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "IPv6 /128 · hostmask :: · /64 subnets: < 1 (/64) · hosts: 1"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong mask6 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong mask6 subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v22_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("adler", "adler", "checksum"),
        mk_test_desktop_app("ieee64", "ieee64", "float64"),
        mk_test_desktop_app("mask6", "mask6", "ipv6"),
    ]);

    for bare in ["adler", "adler   ", "ieee64", "ieee64   ", "mask6", "mask6   "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in ["adler", "ieee64", "mask6"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }

    for (q, want_out) in [
        ("adler Wikipedia", "0x11E60398"),
        ("ieee64 1.0", "0x3FF0000000000000"),
        ("ieee64 0x3FF0_0000_0000_0000", "1.0"),
        ("mask6 /64", "ffff:ffff:ffff:ffff::"),
        ("mask6 127", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffe"),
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
fn omniray_v22_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("adler\u{3000}Wikipedia", "0x11E60398"), ("adler\u{00A0}hello", "0x062C0215"),
        ("ieee64\u{3000}1.0", "0x3FF0000000000000"), ("ieee64\u{00A0}0x3FF0_0000_0000_0000", "1.0"),
        ("mask6\u{3000}/64", "ffff:ffff:ffff:ffff::"), ("mask6\u{00A0}32", "ffff:ffff::"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }

    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "adler\u{3000}", "ieee64\u{00A0}", "mask6\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }

    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v22_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("adler {big_text}"),
        format!("ieee64 {big_text}"),
        format!("ieee64 0x{big_text}"),
        format!("mask6 {big_text}"),
        format!("mask6 /{big_text}"),
    ];

    for bad_q in [
        "adler", "adler   ", "adler \t ",
        "adler \u{202E}secret", "adler foo\u{200B}bar", "adler foo\x1bbar",
        "adler \u{FEFF}hello", "adler \u{061C}abc", "adler hello\x07", "adler hello\u{0000}",
        "ieee64", "ieee64   ",
        "ieee64 0x", "ieee64 0x3FF0", "ieee64 0x3FF00000000000000", "ieee64 0xZZZZ000000000000",
        "ieee64 abc", "ieee64 1.2.3",
        "ieee64 \u{202E}1.0", "ieee64 1.0\u{200B}", "ieee64 1.0\x1b",
        "ieee64 \u{061C}0x3FF0000000000000", "ieee64 0x3FF0000000000000\u{0000}",
        "mask6", "mask6   ", "mask6 /", "mask6 //64", "mask6 -1", "mask6 /-1",
        "mask6 129", "mask6 /129", "mask6 999", "mask6 abc", "mask6 /abc", "mask6 64.0",
        "mask6 \u{202E}/64", "mask6 /64\u{200B}", "mask6 /64\x07", "mask6 \u{FEFF}64", "mask6 64\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v22 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v22 query must not emit Calc");
    }
}

#[test]
fn omniray_v22_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "adler Wikipedia", "ADLER 你好", "adler hello",
        "ieee64 0.0", "ieee64 -0.0", "ieee64 1.0", "ieee64 -2.5",
        "ieee64 inf", "ieee64 -inf", "ieee64 nan",
        "ieee64 0x3FF0_0000_0000_0000", "ieee64 0x0000000000000001", "ieee64 0x7FF8000000000001",
        "mask6 /0", "mask6 32", "mask6 /48", "mask6 /64", "mask6 80", "mask6 /120", "mask6 127", "MASK6 /128",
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
