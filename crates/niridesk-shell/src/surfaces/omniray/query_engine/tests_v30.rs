//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v30 offline utilities (`cobs`, `geohash`, `b91`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo on `cobs` and `b91`,
//! non-ASCII whitespace non-panic behavior, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `wire_geo_tools` caps: COBS raw (512 B), Geohash input (96 B), basE91 raw (512 B) / enc (640).
const OVERSIZED_COBS_BYTES: usize = 513;
const OVERSIZED_GEOHASH_LEN: usize = 97;
const OVERSIZED_B91_BYTES: usize = 513;
const OVERSIZED_B91_ENC_LEN: usize = 641;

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
    assert!(eval.color.is_none(), "offline v30 tool '{query}' must not emit a color swatch");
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
fn omniray_v30_cobs_encodes_decodes_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("cobs enc 0x00", "0x0101", "COBS · enc · 1 B -> 2 B · hex", &["0x00"][..]),
        ("cobs enc 0x0000", "0x010101", "COBS · enc · 2 B -> 3 B · hex", &["0x0000"][..]),
        ("COBS ENC 0x11220033", "0x0311220233", "COBS · enc · 4 B -> 5 B · hex", &["11220033"][..]),
        // Zero-free COBS frames encode as `[len+1, literal bytes...]`, so `0x0511223344` legitimately contains `11223344`.
        ("cobs enc 0X11223344", "0x0511223344", "COBS · enc · 4 B -> 5 B · hex", &[][..]),
        ("cobs enc hello", "0x0668656C6C6F", "COBS · enc · 5 B -> 6 B · utf8", &["hello"][..]),
        ("cobs dec 0x0311220233", "0x11220033", "COBS · dec · 5 B -> 4 B · bin", &["031122", "0311220233"][..]),
        ("COBS DEC 0x0668656C6C6F", "0x68656C6C6F", "COBS · dec · 6 B -> 5 B · utf8", &["hello", "0x0668656C6C6F"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong cobs output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong cobs subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "cobs enc secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v30_geohash_encodes_and_decodes_canonical_vectors() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("geohash 57.64911,10.40744", "u4pruyd", "Geohash · enc · p7 · 57.64911,10.40744"),
        ("geohash 57.64911,10.40744 11", "u4pruydqqvj", "Geohash · enc · p11 · 57.64911,10.40744"),
        ("geohash 57.64911, 10.40744 prec=11", "u4pruydqqvj", "Geohash · enc · p11 · 57.64911,10.40744"),
        ("GEOHASH 57.64911,10.40744 PREC=11", "u4pruydqqvj", "Geohash · enc · p11 · 57.64911,10.40744"),
        ("geohash 0,0", "s000000", "Geohash · enc · p7 · 0.00000,0.00000"),
        ("geohash -90,-180 6", "000000", "Geohash · enc · p6 · -90.00000,-180.00000"),
        ("geohash 90,180 6", "zzzzzz", "Geohash · enc · p6 · 90.00000,180.00000"),
        ("geohash dec u4pruydqqvj", "57.649111,10.407440", "Geohash · dec · p11 · lat [57.6491,57.6491] · lon [10.4074,10.4074]"),
        ("GEOHASH DEC U4PRUYDQQVJ", "57.649111,10.407440", "Geohash · dec · p11 · lat [57.6491,57.6491] · lon [10.4074,10.4074]"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong geohash output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong geohash subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v30_b91_encodes_decodes_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("b91 enc test", "fPNKd", "basE91 · enc · 4 B -> 5 chars · utf8", &["test"][..]),
        ("B91 ENC 0x74657374", "fPNKd", "basE91 · enc · 4 B -> 5 chars · hex", &["74657374"][..]),
        ("b91 enc A", "%A", "basE91 · enc · 1 B -> 2 chars · utf8", &[][..]),
        ("b91 enc hello", "TPwJh>A", "basE91 · enc · 5 B -> 7 chars · utf8", &["hello"][..]),
        ("b91 dec fPNKd", "0x74657374", "basE91 · dec · 5 chars -> 4 B · utf8", &["test", "fPNKd"][..]),
        ("b91 dec AA", "0x00", "basE91 · dec · 2 chars -> 1 B · bin", &["AA"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b91 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b91 subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "b91 enc secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v30_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("cobs", "cobs", "framing"),
        mk_test_desktop_app("geohash", "geohash", "geo"),
        mk_test_desktop_app("b91", "b91", "base91"),
    ]);
    for bare in ["cobs", "cobs   ", "COBS", "geohash", "geohash   ", "GEOHASH", "b91", "b91   ", "B91"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["cobs", "geohash", "b91"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("cobs enc 0x11220033", "0x0311220233"),
        ("geohash 57.64911,10.40744 11", "u4pruydqqvj"),
        ("b91 enc test", "fPNKd"),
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
fn omniray_v30_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("cobs\u{3000}dec\u{00A0}0x0311220233", "0x11220033"),
        ("cobs\u{00A0}enc\u{3000}hello", "0x0668656C6C6F"),
        ("geohash\u{3000}57.64911,10.40744\u{00A0}11", "u4pruydqqvj"),
        ("geohash\u{00A0}dec\u{3000}u4pruydqqvj", "57.649111,10.407440"),
        ("b91\u{00A0}enc\u{3000}test", "fPNKd"),
        ("b91\u{3000}dec\u{00A0}fPNKd", "0x74657374"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "cobs\u{3000}", "geohash\u{00A0}", "b91\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v30_rejects_malformed_overflow_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_cobs_txt = "a".repeat(OVERSIZED_COBS_BYTES);
    let big_cobs_hex = "aa".repeat(OVERSIZED_COBS_BYTES);
    let big_cobs_excess = format!("{}060102030405", "FF".repeat(255).repeat(2));
    let big_geo = "1".repeat(OVERSIZED_GEOHASH_LEN);
    let big_b91_txt = "a".repeat(OVERSIZED_B91_BYTES);
    let big_b91_hex = "61".repeat(OVERSIZED_B91_BYTES);
    let big_b91_enc = "A".repeat(OVERSIZED_B91_ENC_LEN);
    let big_b91_raw_overflow = "A".repeat(587);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("cobs enc {big_cobs_txt}"), format!("cobs enc 0x{big_cobs_hex}"),
        format!("cobs dec 0x{big_cobs_excess}"), format!("cobs enc {big_max}"),
        format!("geohash {big_geo}"), format!("geohash {big_max}"),
        format!("b91 enc {big_b91_txt}"), format!("b91 enc 0x{big_b91_hex}"),
        format!("b91 dec {big_b91_enc}"), format!("b91 dec {big_b91_raw_overflow}"), format!("b91 enc {big_max}"),
    ];
    for bad_q in [
        "cobs", "cobs   ", "cobs enc", "cobs enc   ", "cobs enc 0x", "cobs enc 0x1", "cobs enc 0xGG",
        "cobs dec", "cobs dec   ", "cobs dec 0101", "cobs dec 0x", "cobs dec 0x1",
        "cobs dec 0x00", "cobs dec 0x01", "cobs dec 0x0311", "cobs dec 0x031100",
        "cobs dec 0x0101 0x01", "cobs raw 0x0101",
        "cobs enc a\u{202E}b", "cobs enc a\u{200B}b", "cobs enc a\x1bb", "cobs enc \u{FEFF}a",
        "cobs enc \u{061C}a", "cobs enc a\x07", "cobs enc a\u{0000}", "cobs dec \u{009B}0x0101",
        "geohash", "geohash   ", "geohash 57.64911", "geohash 57.64911,", "geohash ,10.40744",
        "geohash 57.64911,10.40744,1", "geohash 57.64911,10.40744 0", "geohash 57.64911,10.40744 13",
        "geohash 57.64911,10.40744 -1", "geohash 57.64911,10.40744 11 12",
        "geohash 57.64911,10.40744 prec=0", "geohash 57.64911,10.40744 prec=abc",
        "geohash 91,0", "geohash -91,0", "geohash 0,181", "geohash 0,-181",
        "geohash nan,0", "geohash inf,0", "geohash 1e2,0",
        "geohash dec", "geohash dec   ", "geohash dec a", "geohash dec u4p u4p",
        "geohash dec u4pruydqqvj12", "geohash 57.6\u{202E}4,10.4", "geohash 57.6\u{200B}4,10.4",
        "geohash dec u4p\x1bruyd", "geohash \u{FEFF}0,0", "geohash \u{061C}0,0",
        "geohash 0,0\x07", "geohash 0,0\u{0000}", "geohash dec \u{009B}u4p",
        "b91", "b91   ", "b91 enc", "b91 enc   ", "b91 enc 0x", "b91 enc 0x1", "b91 enc 0xZZ",
        "b91 dec", "b91 dec   ", "b91 dec -abc", "b91 dec 'abc", "b91 dec \\abc",
        "b91 dec fP NKd", "b91 raw test",
        "b91 enc te\u{202E}st", "b91 enc te\u{200B}st", "b91 enc te\x1bst", "b91 enc \u{FEFF}test",
        "b91 enc \u{061C}test", "b91 enc test\x07", "b91 enc test\u{0000}", "b91 dec \u{009B}fPNKd",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v30 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v30 query must not emit Calc");
    }
}

#[test]
fn omniray_v30_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "cobs enc 0x00", "cobs enc 0x0000", "COBS ENC 0x11220033", "cobs enc 0X11223344",
        "cobs enc hello", "cobs dec 0x0311220233", "COBS DEC 0x0668656C6C6F",
        "geohash 57.64911,10.40744", "geohash 57.64911,10.40744 11",
        "geohash 0,0", "geohash -90,-180 6", "geohash 90,180 6", "geohash dec u4pruydqqvj",
        "b91 enc test", "B91 ENC 0x74657374", "b91 enc A", "b91 enc hello",
        "b91 dec fPNKd", "b91 dec AA",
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
