//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v33 offline utilities (`braille`, `soundex`, `polybius`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo, non-ASCII whitespace non-panic
//! behavior, malformed/Bidi/control/oversized rejection, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `cipher_phonetic_tools` caps: Braille dec (8), Soundex (64), Polybius (32).
const OVERSIZED_BRAILLE_DEC_CELLS: usize = 9;
const OVERSIZED_SOUNDEX_LEN: usize = 65;
const OVERSIZED_POLYBIUS_CHARS: usize = 33;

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
    assert!(eval.color.is_none(), "offline v33 tool '{query}' must not emit a color swatch");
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
fn omniray_v33_braille_mask_dots_and_dec_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("braille mask 0x00", "\u{2800}", "Braille · 0x00 · dots none", &["mask"][..]),
        ("BRAILLE DOTS 125", "\u{2813}", "Braille · 0x13 · dots 125", &["BRAILLE", "DOTS"][..]),
        ("braille dots 521", "\u{2813}", "Braille · 0x13 · dots 125", &["521"][..]),
        ("braille dots 87654321", "\u{28FF}", "Braille · 0xFF · dots 12345678", &["87654321", "8765"][..]),
        ("braille mask 0Xff", "\u{28FF}", "Braille · 0xFF · dots 12345678", &["0Xff", "mask"][..]),
        ("braille mask 0x7", "\u{2807}", "Braille · 0x07 · dots 123", &["0x7", "mask"][..]),
        ("braille dec \u{2813}", "0x13 (dots 125)", "Braille · dec · 1 cell", &["\u{2813}"][..]),
        ("braille dec \u{2800}\u{2813}\u{28FF}",
            "0x00 (dots none), 0x13 (dots 125), 0xFF (dots 12345678)",
            "Braille · dec · 3 cells", &["\u{2800}", "\u{2813}", "\u{28FF}"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong braille output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong braille subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
}

#[test]
fn omniray_v33_soundex_matches_knuth_nara_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("soundex Robert", "R163", "Soundex · 6 letters -> 4 chars", &["Robert", "obert"][..]),
        ("soundex Rupert", "R163", "Soundex · 6 letters -> 4 chars", &["Rupert", "upert"][..]),
        ("soundex Rubin", "R150", "Soundex · 5 letters -> 4 chars", &["Rubin", "ubin"][..]),
        ("soundex Ashcraft", "A261", "Soundex · 8 letters -> 4 chars", &["Ashcraft", "Ash"][..]),
        ("soundex Ashcroft", "A261", "Soundex · 8 letters -> 4 chars", &["Ashcroft", "Ash"][..]),
        ("soundex Tymczak", "T522", "Soundex · 7 letters -> 4 chars", &["Tymczak", "Tym"][..]),
        ("soundex Pfister", "P236", "Soundex · 7 letters -> 4 chars", &["Pfister", "fister"][..]),
        ("SOUNDEX Honeyman", "H555", "Soundex · 8 letters -> 4 chars", &["Honeyman", "Honey"][..]),
        ("soundex Washington", "W252", "Soundex · 10 letters -> 4 chars", &["Washington", "Wash"][..]),
        ("soundex a", "A000", "Soundex · 1 letter -> 4 chars", &["soundex"][..]),
        // `omniray_dev::try_eval_dev_tool` outer-trims `arg` before `eval_soundex`.
        ("soundex  Robert  ", "R163", "Soundex · 6 letters -> 4 chars", &["Robert", "obert"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong soundex output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong soundex subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "soundex SecretKey";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["SecretKey", "Secret", "secret"]);
    }
}

#[test]
fn omniray_v33_polybius_encodes_decodes_merges_ij_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("polybius enc hello", "23 15 31 31 34", "Polybius · enc · 5 chars", &["hello", "hell"][..]),
        ("POLYBIUS ENC java", "24 11 51 11", "Polybius · enc · 4 chars", &["java", "JAVA"][..]),
        ("polybius enc hi world", "23 24 52 34 42 31 14", "Polybius · enc · 7 chars", &["world", "hi"][..]),
        ("polybius dec 23 15 31 31 34", "HELLO", "Polybius · dec · 5 pairs", &["23 15", "31 34"][..]),
        ("polybius dec 2315313134", "HELLO", "Polybius · dec · 5 pairs", &["2315", "3134"][..]),
        ("polybius dec 24", "I", "Polybius · dec · 1 pair", &["24"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong polybius output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong polybius subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "polybius enc secretkey";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secretkey", "secret"]);
    }
}

#[test]
fn omniray_v33_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("braille", "braille", "tactile"),
        mk_test_desktop_app("soundex", "soundex", "phonetic"),
        mk_test_desktop_app("polybius", "polybius", "cipher"),
    ]);
    for bare in [
        "braille", "braille   ", "BRAILLE",
        "soundex", "soundex   ", "SOUNDEX",
        "polybius", "polybius   ", "POLYBIUS",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["braille", "soundex", "polybius"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("braille dots 125", "\u{2813}"),
        ("soundex Robert", "R163"),
        ("polybius enc hello", "23 15 31 31 34"),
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
fn omniray_v33_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("braille\u{3000}dots\u{00A0}125", "\u{2813}"),
        ("braille\u{3000}mask\u{00A0}0x13", "\u{2813}"),
        ("braille\u{3000}dec\u{00A0}\u{2813}", "0x13 (dots 125)"),
        ("soundex\u{00A0}Robert", "R163"),
        ("soundex\u{3000}Ashcraft", "A261"),
        ("polybius\u{3000}enc\u{00A0}hello", "23 15 31 31 34"),
        ("polybius\u{00A0}dec\u{3000}23 15 31 31 34", "HELLO"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "braille\u{3000}", "soundex\u{00A0}", "polybius\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v33_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_braille = "\u{2801}".repeat(OVERSIZED_BRAILLE_DEC_CELLS);
    let big_soundex = "a".repeat(OVERSIZED_SOUNDEX_LEN);
    let big_poly_enc = "a".repeat(OVERSIZED_POLYBIUS_CHARS);
    let big_poly_dec = "11".repeat(OVERSIZED_POLYBIUS_CHARS);
    let big_max = "a".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("braille dec {big_braille}"), "braille dots 123456789".to_string(),
        format!("braille mask {big_max}"),
        format!("soundex {big_soundex}"), format!("soundex {big_max}"),
        format!("polybius enc {big_poly_enc}"), format!("polybius dec {big_poly_dec}"),
        format!("polybius enc {big_max}"),
    ];
    for bad_q in [
        "braille", "braille   ", "braille mask", "braille mask 00", "braille mask 0x",
        "braille mask 0x100", "braille mask 0x000", "braille mask 0xGG", "braille mask 0x00 extra",
        "braille dots", "braille dots 0", "braille dots 9", "braille dots 11", "braille dots 1a",
        "braille dots 1 2", "braille dec", "braille dec A", "braille dec \u{27FF}",
        "braille dec \u{2900}", "braille dec \u{2813}x", "braille dec \u{2813} \u{2800}",
        "braille enc 0x13", "braille mask 0x0\u{202E}0", "braille dots 1\u{200B}2",
        "braille \u{FEFF}mask 0x13", "braille \u{061C}dots 125", "braille dec \u{2813}\x1b",
        "braille dec \u{2813}\x07", "braille dec \u{2813}\u{0000}", "braille \u{009B}dec \u{2813}",
        "soundex", "soundex   ", "soundex Robert1", "soundex 123", "soundex foo bar",
        "soundex foo-bar", "soundex foo_bar", "soundex café", "soundex a\u{00A0}b",
        "soundex Rob\u{202E}ert", "soundex Rob\u{200B}ert", "soundex Rob\x1bert",
        "soundex \u{FEFF}Robert", "soundex \u{061C}Robert", "soundex Robert\x07",
        "soundex Robert\u{0000}", "soundex \u{009B}Robert",
        "polybius", "polybius   ", "polybius enc", "polybius enc   ", "polybius enc hi1",
        "polybius enc hi!", "polybius enc a_b", "polybius enc café", "polybius enc a\u{00A0}b",
        "polybius dec", "polybius dec   ", "polybius dec 2", "polybius dec 23 1",
        "polybius dec 01", "polybius dec 10", "polybius dec 61", "polybius dec 16",
        "polybius dec 2a", "polybius dec 23\u{00A0}15", "polybius rot hello",
        "polybius enc he\u{202E}llo", "polybius enc he\u{200B}llo", "polybius enc he\x1bllo",
        "polybius \u{FEFF}enc hello", "polybius \u{061C}dec 2315", "polybius dec 23\x0715",
        "polybius dec 23\u{0000}15", "polybius \u{009B}dec 23",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v33 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v33 query must not emit Calc");
    }
}

#[test]
fn omniray_v33_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "braille mask 0x00", "BRAILLE DOTS 125", "braille dots 12345678", "braille mask 0x7",
        "braille dec \u{2813}", "braille dec \u{2800}\u{2813}\u{28FF}",
        "soundex Robert", "soundex Ashcraft", "SOUNDEX Honeyman", "soundex a",
        "polybius enc hello", "POLYBIUS ENC java", "polybius enc hi world",
        "polybius dec 23 15 31 31 34", "polybius dec 2315313134", "polybius dec 24",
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
