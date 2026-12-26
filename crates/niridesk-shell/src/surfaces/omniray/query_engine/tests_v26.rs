//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v26 offline utilities (`damm`, `isbn`, `ean`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-digit echo on `damm` & `ean`, non-ASCII
//! whitespace non-panic behavior, and `validate_single_language_copy` purity under both locales.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `checkdigit_tools::MAX_CHECKDIGIT_INPUT_BYTES` (128) + 1.
const OVERSIZED_CHECKDIGIT_BYTES: usize = 129;
// Matches `checkdigit_tools::MAX_DAMM_DIGITS` (64) + 1.
const OVERSIZED_DAMM_DIGITS: usize = 65;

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
    assert!(eval.color.is_none(), "offline v26 tool '{query}' must not emit a color swatch");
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
fn omniray_v26_damm_validates_and_checks_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("damm 572", "INVALID", "Damm · INVALID · 3 digits · next 4 · expected 7", &["572"][..]),
        ("damm 5724", "VALID", "Damm · VALID · 4 digits · next 0 · expected 4", &["5724", "572"][..]),
        ("DAMM 57-24", "VALID", "Damm · VALID · 4 digits · next 0 · expected 4", &["57-24", "5724", "572"][..]),
        ("damm 5 7 2 5", "INVALID", "Damm · INVALID · 4 digits · next 4 · expected 4", &["5 7 2 5", "5725", "572"][..]),
        ("damm 0", "VALID", "Damm · VALID · 1 digits · next 0 · expected 0", &[][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong damm output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong damm subtitle for '{q}'");
            for needle in forbidden {
                assert!(!eval.primary_output.contains(needle), "damm output echoed '{needle}' for '{q}'");
                assert!(!eval.subtitle.contains(needle), "damm subtitle echoed '{needle}' for '{q}'");
            }
        }
    }
    let secret_q = "damm 4532-0151-1283-0366";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        for needle in ["4532-0151-1283-0366", "4532015112830366", "4532", "0151", "1283", "0366"] {
            assert!(!eval.primary_output.contains(needle), "damm output echoed '{needle}'");
            assert!(!eval.subtitle.contains(needle), "damm subtitle echoed '{needle}'");
        }
    }
}

#[test]
fn omniray_v26_isbn_validates_and_converts_bidirectionally() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("isbn 0-306-40615-2", "9780306406157", "ISBN-10 · VALID · ISBN-13 9780306406157 · check 2"),
        ("isbn 978-0-306-40615-7", "0306406152", "ISBN-13 · VALID · ISBN-10 0306406152 · check 7"),
        ("isbn 0-8044-2957-x", "9780804429573", "ISBN-10 · VALID · ISBN-13 9780804429573 · check X"),
        ("isbn 978-0-8044-2957-3", "080442957X", "ISBN-13 · VALID · ISBN-10 080442957X · check 3"),
        ("isbn 979-10-90636-07-1", "9791090636071", "ISBN-13 · VALID · no ISBN-10 · check 1"),
        ("isbn 0-306-40615-3", "INVALID", "ISBN-10 · INVALID · expected 2"),
        ("isbn 0-8044-2957-0", "INVALID", "ISBN-10 · INVALID · expected X"),
        ("isbn 978-0-306-40615-0", "INVALID", "ISBN-13 · INVALID · expected 7"),
        ("isbn 979-10-90636-07-9", "INVALID", "ISBN-13 · INVALID · expected 1"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong isbn output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong isbn subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v26_ean_validates_and_calculates_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("ean 9638507", "4", "EAN-8 prefix · 7 digits · check 4", &["9638507", "9638"][..]),
        ("ean 9638-5074", "VALID", "EAN-8 · VALID · 8 digits · expected 4", &["9638-5074", "96385074", "9638"][..]),
        ("ean 96385075", "INVALID", "EAN-8 · INVALID · 8 digits · expected 4", &["96385075", "9638"][..]),
        ("ean 03600029145", "2", "UPC-A prefix · 11 digits · check 2", &["03600029145", "0360"][..]),
        ("EAN 0 36000 29145 2", "VALID", "UPC-A · VALID · 12 digits · expected 2",
            &["0 36000 29145 2", "036000291452", "36000", "29145"][..]),
        ("ean 036000291459", "INVALID", "UPC-A · INVALID · 12 digits · expected 2",
            &["036000291459", "36000", "29145"][..]),
        ("ean 4006381333931", "VALID", "EAN-13 · VALID · 13 digits · expected 1",
            &["4006381333931", "4006", "3813"][..]),
        ("ean 4006381333930", "INVALID", "EAN-13 · INVALID · 13 digits · expected 1",
            &["4006381333930", "4006", "3813"][..]),
        ("ean 10012345678902", "VALID", "GTIN-14 · VALID · 14 digits · expected 2",
            &["10012345678902", "1001", "2345", "6789"][..]),
        ("ean 10012345678903", "INVALID", "GTIN-14 · INVALID · 14 digits · expected 2",
            &["10012345678903", "1001", "2345", "6789"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong ean output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong ean subtitle for '{q}'");
            for needle in forbidden {
                assert!(!eval.primary_output.contains(needle), "ean output echoed '{needle}' for '{q}'");
                assert!(!eval.subtitle.contains(needle), "ean subtitle echoed '{needle}' for '{q}'");
            }
        }
    }
}

#[test]
fn omniray_v26_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("damm", "damm", "checksum"),
        mk_test_desktop_app("isbn", "isbn", "book"),
        mk_test_desktop_app("ean", "ean", "barcode"),
    ]);
    for bare in ["damm", "damm   ", "DAMM", "isbn", "isbn   ", "ISBN", "ean", "ean   ", "EAN"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["damm", "isbn", "ean"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("damm 5724", "VALID"),
        ("isbn 0-306-40615-2", "9780306406157"),
        ("isbn 978-0-306-40615-7", "0306406152"),
        ("ean 9638507", "4"),
        ("ean 4006381333931", "VALID"),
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
fn omniray_v26_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("damm\u{3000}5724", "VALID"),
        ("damm\u{00A0}572", "INVALID"),
        ("isbn\u{00A0}0-306-40615-2", "9780306406157"),
        ("isbn\u{3000}978-0-306-40615-7", "0306406152"),
        ("ean\u{3000}96385074", "VALID"),
        ("ean\u{00A0}9638507", "4"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "damm\u{3000}", "isbn\u{00A0}", "ean\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v26_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_damm = "1".repeat(OVERSIZED_DAMM_DIGITS);
    let big_check = "1".repeat(OVERSIZED_CHECKDIGIT_BYTES);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("damm {big_damm}"), format!("damm {big_check}"), format!("damm {big_max}"),
        format!("isbn {big_check}"), format!("isbn {big_max}"),
        format!("ean {big_check}"), format!("ean {big_max}"),
    ];
    for bad_q in [
        "damm", "damm   ", "damm \t ", "damm ---", "damm 123a", "damm 57_24", "damm 57\u{00A0}24", "damm +5724",
        "damm \u{202E}5724", "damm 57\u{200B}24", "damm 57\x1b24",
        "damm \u{FEFF}5724", "damm \u{061C}0", "damm 0\x07", "damm 0\u{0000}",
        "isbn", "isbn   ", "isbn ---", "isbn 0-306-40615", "isbn 0-306-40615-22",
        "isbn 0-306-4061X-2", "isbn 977-0-306-40615-7", "isbn 978-0-306-40615-X",
        "isbn 0_306_40615_2", "isbn 0\u{00A0}306 40615 2",
        "isbn \u{202E}0-306-40615-2", "isbn 0-306\u{200B}-40615-2", "isbn 0-306\x1b-40615-2",
        "isbn \u{FEFF}978-0-306-40615-7", "isbn \u{061C}0-306-40615-2", "isbn 0-306-40615-2\x07", "isbn 0-306-40615-2\u{0000}",
        "ean", "ean   ", "ean ---", "ean 123456", "ean 123456789", "ean 1234567890", "ean 123456789012345",
        "ean 9638507a", "ean 9638_5074", "ean 9638\u{00A0}5074",
        "ean \u{202E}96385074", "ean 9638\u{200B}5074", "ean 9638\x1b5074",
        "ean \u{FEFF}96385074", "ean \u{061C}96385074", "ean 96385074\x07", "ean 96385074\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v26 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v26 query must not emit Calc");
    }
}

#[test]
fn omniray_v26_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "damm 572", "damm 5724", "DAMM 57-24", "damm 5 7 2 5", "damm 0",
        "isbn 0-306-40615-2", "isbn 978-0-306-40615-7", "isbn 0-8044-2957-x", "isbn 978-0-8044-2957-3",
        "isbn 979-10-90636-07-1", "isbn 0-306-40615-3", "isbn 0-8044-2957-0", "isbn 978-0-306-40615-0",
        "isbn 979-10-90636-07-9",
        "ean 9638507", "ean 9638-5074", "ean 96385075", "ean 03600029145", "EAN 0 36000 29145 2",
        "ean 036000291459", "ean 4006381333931", "ean 4006381333930", "ean 10012345678902", "ean 10012345678903",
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
