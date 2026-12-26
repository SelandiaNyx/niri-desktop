//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v27 offline utilities (`verhoeff`, `iban`, `vin`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo on all 3 (`verhoeff`, `iban`,
//! `vin`), non-ASCII whitespace non-panic behavior, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `iso_id_tools::MAX_ISO_ID_INPUT_BYTES` (128) + 1.
const OVERSIZED_ISO_ID_BYTES: usize = 129;
// Matches `iso_id_tools::MAX_VERHOEFF_DIGITS` (64) + 1.
const OVERSIZED_VERHOEFF_DIGITS: usize = 65;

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
    assert!(eval.color.is_none(), "offline v27 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(!text.chars().any(is_bidi_or_invisible_format), "{field} leaked Bidi char for '{query}'");
    }
}

fn assert_no_echo(query: &str, eval: &OmniEvalResult, forbidden: &[&str]) {
    for needle in forbidden {
        assert!(!eval.primary_output.contains(needle), "output echoed '{needle}' for '{query}'");
        assert!(!eval.subtitle.contains(needle), "subtitle echoed '{needle}' for '{query}'");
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
fn omniray_v27_verhoeff_validates_and_checks_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("verhoeff 236", "VALID", "Verhoeff · VALID · 3 digits · next 3 · expected 6", &["236"][..]),
        ("verhoeff 2363", "VALID", "Verhoeff · VALID · 4 digits · next 4 · expected 3", &["2363", "236"][..]),
        ("VERHOEFF 23-63", "VALID", "Verhoeff · VALID · 4 digits · next 4 · expected 3", &["23-63", "2363", "236"][..]),
        ("verhoeff 2 3 6 4", "INVALID", "Verhoeff · INVALID · 4 digits · next 7 · expected 3", &["2 3 6 4", "2364", "236"][..]),
        ("verhoeff 0", "VALID", "Verhoeff · VALID · 1 digits · next 4 · expected 0", &[][..]),
        ("verhoeff 123451", "VALID", "Verhoeff · VALID · 6 digits · next 0 · expected 1", &["123451", "12345", "1234"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong verhoeff output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong verhoeff subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "verhoeff 4532-0151-1283-0366";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["4532-0151-1283-0366", "4532015112830366", "4532", "0151", "1283", "0366"]);
    }
}

#[test]
fn omniray_v27_iban_validates_without_raw_account_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("iban DE89 3704 0044 0532 0130 00", "VALID", "IBAN · DE · VALID · 22/22 chars · mod97 1",
            &["DE89 3704 0044 0532 0130 00", "DE89370400440532013000", "DE89", "3704", "0044", "0532", "0130"][..]),
        ("IBAN gb82-west-1234-5698-7654-32", "VALID", "IBAN · GB · VALID · 22/22 chars · mod97 1",
            &["gb82-west-1234-5698-7654-32", "GB82WEST12345698765432", "GB82", "WEST", "west", "1234", "5698", "7654"][..]),
        ("iban FR14 2004 1010 0505 0001 3M02 606", "VALID", "IBAN · FR · VALID · 27/27 chars · mod97 1",
            &["FR1420041010050500013M02606", "FR14", "2004", "1010", "0505", "3M02", "606"][..]),
        ("iban NL91 ABNA 0417 1643 00", "VALID", "IBAN · NL · VALID · 18/18 chars · mod97 1",
            &["NL91ABNA0417164300", "NL91", "ABNA", "0417", "1643"][..]),
        ("iban CH93 0076 2011 6238 5295 7", "VALID", "IBAN · CH · VALID · 21/21 chars · mod97 1",
            &["CH9300762011623852957", "CH93", "0076", "2011", "6238", "5295"][..]),
        ("iban NO93 8601 1117 947", "VALID", "IBAN · NO · VALID · 15/15 chars · mod97 1",
            &["NO9386011117947", "NO93", "8601", "1117", "947"][..]),
        ("iban DE89 3704 0044 0532 0130 01", "INVALID", "IBAN · DE · INVALID · 22/22 chars · mod97 28",
            &["DE89370400440532013001", "DE89", "3704", "0044", "0532", "0130"][..]),
        ("iban DE001234567890123456", "INVALID", "IBAN · DE · INVALID · 20/22 chars · mod97 69",
            &["DE001234567890123456", "DE00", "1234", "5678", "9012", "3456"][..]),
        ("iban ZZ00123456789012345", "INVALID", "IBAN · ZZ · INVALID · 19 chars · mod97 65",
            &["ZZ00123456789012345", "ZZ00", "1234", "5678", "9012", "345"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong iban output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong iban subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
}

#[test]
fn omniray_v27_vin_validates_without_raw_vin_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("vin 1M8GDM9AXKP042788", "VALID", "VIN · VALID · 17 chars · check X · expected X",
            &["1M8GDM9AXKP042788", "1M8G", "DM9A", "KP04", "2788", "KP042788"][..]),
        ("VIN 1m8g-dm9a-xkp0-42788", "VALID", "VIN · VALID · 17 chars · check X · expected X",
            &["1m8g-dm9a-xkp0-42788", "1M8GDM9AXKP042788", "1M8G", "1m8g", "DM9A", "dm9a", "2788"][..]),
        ("vin 1HGCM82633A004352", "VALID", "VIN · VALID · 17 chars · check 3 · expected 3",
            &["1HGCM82633A004352", "1HGC", "M826", "3A00", "4352", "004352"][..]),
        ("vin 1M8GDM9A0KP042788", "INVALID", "VIN · INVALID · 17 chars · check 0 · expected X",
            &["1M8GDM9A0KP042788", "1M8G", "DM9A", "KP04", "2788"][..]),
        ("vin 1HGCM826A3A004352", "INVALID", "VIN · INVALID · 17 chars · check A · expected 3",
            &["1HGCM826A3A004352", "1HGC", "M826", "3A00", "4352"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong vin output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong vin subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
}

#[test]
fn omniray_v27_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("verhoeff", "verhoeff", "checksum"),
        mk_test_desktop_app("iban", "iban", "bank"),
        mk_test_desktop_app("vin", "vin", "vehicle"),
    ]);
    for bare in ["verhoeff", "verhoeff   ", "VERHOEFF", "iban", "iban   ", "IBAN", "vin", "vin   ", "VIN"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["verhoeff", "iban", "vin"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("verhoeff 2363", "VALID"),
        ("iban DE89 3704 0044 0532 0130 00", "VALID"),
        ("vin 1M8GDM9AXKP042788", "VALID"),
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
fn omniray_v27_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("verhoeff\u{3000}2363", "VALID"),
        ("verhoeff\u{00A0}2364", "INVALID"),
        ("iban\u{00A0}DE89 3704 0044 0532 0130 00", "VALID"),
        ("iban\u{3000}DE89 3704 0044 0532 0130 01", "INVALID"),
        ("vin\u{3000}1M8GDM9AXKP042788", "VALID"),
        ("vin\u{00A0}1M8GDM9A0KP042788", "INVALID"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "verhoeff\u{3000}", "iban\u{00A0}", "vin\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v27_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_verhoeff = "1".repeat(OVERSIZED_VERHOEFF_DIGITS);
    let big_iso = "1".repeat(OVERSIZED_ISO_ID_BYTES);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("verhoeff {big_verhoeff}"), format!("verhoeff {big_iso}"), format!("verhoeff {big_max}"),
        format!("iban DE00{big_iso}"), format!("iban DE00{big_max}"),
        format!("vin {big_iso}"), format!("vin {big_max}"),
    ];
    for bad_q in [
        "verhoeff", "verhoeff   ", "verhoeff \t ", "verhoeff ---", "verhoeff 123a",
        "verhoeff 23_63", "verhoeff 23\u{00A0}63", "verhoeff +2363",
        "verhoeff \u{202E}2363", "verhoeff 23\u{200B}63", "verhoeff 23\x1b63",
        "verhoeff \u{FEFF}2363", "verhoeff \u{061C}0", "verhoeff 0\x07", "verhoeff 0\u{0000}",
        "iban", "iban   ", "iban ---", "iban DE893704004405",
        "iban DE893704004405320130001234567890123", "iban 1289370400440532013000",
        "iban DEAB370400440532013000", "iban DE89_3704_0044_0532_0130_00",
        "iban DE89\u{00A0}3704 0044 0532 0130 00", "iban \u{202E}DE89370400440532013000",
        "iban DE89\u{200B}370400440532013000", "iban DE89\x1b370400440532013000",
        "iban \u{FEFF}DE89370400440532013000", "iban \u{061C}DE89370400440532013000",
        "iban DE89370400440532013000\x07", "iban DE89370400440532013000\u{0000}",
        "vin", "vin   ", "vin ---", "vin 1M8GDM9AXKP04278", "vin 1M8GDM9AXKP0427880",
        "vin 1M8GDM9AXKP04278I", "vin 1M8GDM9AXKP04278O", "vin 1M8GDM9AXKP04278Q",
        "vin 1m8gdm9axkp04278i", "vin 1M8G_DM9A_XKP0_42788", "vin 1M8G\u{00A0}DM9AXKP042788",
        "vin \u{202E}1M8GDM9AXKP042788", "vin 1M8G\u{200B}DM9AXKP042788", "vin 1M8G\x1bDM9AXKP042788",
        "vin \u{FEFF}1M8GDM9AXKP042788", "vin \u{061C}1M8GDM9AXKP042788",
        "vin 1M8GDM9AXKP042788\x07", "vin 1M8GDM9AXKP042788\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v27 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v27 query must not emit Calc");
    }
}

#[test]
fn omniray_v27_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "verhoeff 236", "verhoeff 2363", "VERHOEFF 23-63", "verhoeff 2 3 6 4",
        "verhoeff 0", "verhoeff 123451",
        "iban DE89 3704 0044 0532 0130 00", "IBAN gb82-west-1234-5698-7654-32",
        "iban FR14 2004 1010 0505 0001 3M02 606", "iban NL91 ABNA 0417 1643 00",
        "iban CH93 0076 2011 6238 5295 7", "iban NO93 8601 1117 947",
        "iban DE89 3704 0044 0532 0130 01", "iban DE001234567890123456",
        "iban ZZ00123456789012345",
        "vin 1M8GDM9AXKP042788", "VIN 1m8g-dm9a-xkp0-42788", "vin 1HGCM82633A004352",
        "vin 1M8GDM9A0KP042788", "vin 1HGCM826A3A004352",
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
