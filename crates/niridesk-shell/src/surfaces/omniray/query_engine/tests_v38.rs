//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v38 offline utilities (`gronsfeld`, `porta`, `trifid`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo in subtitles, non-ASCII
//! whitespace non-panic behavior, malformed/Bidi/control/`\u{00A0}`/oversized rejection, and
//! `validate_single_language_copy` purity across both locales.
//!
//! ## Integration Alignment Notes (for merge with `al09` backend)
//! - Exact subtitle prefixes (ASCII-safe `·` separator, zero raw key/text echo):
//!   - `gronsfeld`: `Gronsfeld · enc|dec · key=<klen> · <n> letter(s)` (digits `'0'..='9'`, len `1..=64`).
//!   - `porta`: `Porta · enc|dec · key=<klen> · <n> letter(s)` (reciprocal 13-tableau, alpha key `1..=64`).
//!   - `trifid`: `Trifid · enc|dec · period=<p> · <n> symbol(s)` (27-symbol `A..=Z`+`+` cube, optional `:period` `1..=64`).
//! - Caps: `512` chars per text payload (`513` and `4097` rejected); keys `1..=64` chars;
//!   `\u{00A0}`, Bidi, and controls rejected.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v38 spec caps: text payload 512 chars (+1), cipher key 64 chars (+1).
const MAX_V38_TEXT_CHARS: usize = 512;
const OVERSIZED_V38_CHARS: usize = 513;
const MAX_V38_KEY_CHARS: usize = 64;
const OVERSIZED_V38_KEY_CHARS: usize = 65;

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
    assert!(eval.color.is_none(), "offline v38 tool '{query}' must not emit a color swatch");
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

fn assert_subtitle_no_echo(query: &str, eval: &OmniEvalResult, forbidden: &[&str]) {
    for needle in forbidden {
        assert!(!eval.subtitle.contains(needle), "subtitle echoed '{needle}' for '{query}'");
    }
}

fn assert_subtitle_prefix(query: &str, eval: &OmniEvalResult, expected_prefix: &str) {
    let sub = &eval.subtitle;
    assert!(sub.starts_with(expected_prefix), "subtitle '{sub}' must start with '{expected_prefix}' for '{query}'");
    assert!(sub.contains('·'), "subtitle '{sub}' must use '·' separator for '{query}'");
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
fn omniray_v38_gronsfeld_enc_dec_case_and_non_letter_preserving_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, key_len, want_out, letters, forbidden) in [
        ("gronsfeld 31415 ATTACKATDAWN", "enc", 5, "DUXBHNBXEFZO", 12, &["31415", "ATTACKATDAWN"][..]),
        ("GRONSFELD ENCODE 31415 ATTACKATDAWN", "enc", 5, "DUXBHNBXEFZO", 12, &["31415", "ATTACKATDAWN"][..]),
        ("gronsfeld dec 31415 DUXBHNBXEFZO", "dec", 5, "ATTACKATDAWN", 12, &["31415", "DUXBHNBXEFZO"][..]),
        ("gronsfeld decode 31415 DUXBHNBXEFZO", "dec", 5, "ATTACKATDAWN", 12, &["31415", "DUXBHNBXEFZO"][..]),
        ("gronsfeld 2026 Hello, World! 2026", "enc", 4, "Jenrq, Wqxnd! 2026", 10, &["Hello", "World"][..]),
        ("gronsfeld dec 2026 Jenrq, Wqxnd! 2026", "dec", 4, "Hello, World! 2026", 10, &["Jenrq", "Wqxnd"][..]),
        ("gronsfeld 1234 Arch Linux!", "enc", 4, "Btfl Mkqyy!", 9, &["1234", "Arch", "Linux"][..]),
        ("gronsfeld dec 1234 Btfl Mkqyy!", "dec", 4, "Arch Linux!", 9, &["1234", "Btfl", "Mkqyy"][..]),
        ("gronsfeld 9 Zebra", "enc", 1, "Inkaj", 5, &["Zebra"][..]),
        ("gronsfeld 0123456789 NiriDeskRust", "enc", 10, "NjtlHjyrZdsu", 12, &["0123456789", "NiriDeskRust"][..]),
        ("gronsfeld 7391 OmniRay + GTK4", "enc", 4, "VpwjYdh + HAN4", 10, &["7391", "OmniRay", "GTK4"][..]),
        ("gronsfeld 123 café☕rust", "enc", 3, "dcié☕swvu", 7, &["caf", "rust"][..]),
        ("gronsfeld dec 123 dcié☕swvu", "dec", 3, "café☕rust", 7, &["123", "dci", "swvu"][..]),
        ("gronsfeld 5 z", "enc", 1, "e", 1, &["5", "z"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Gronsfeld · {mode} · key={key_len} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong gronsfeld output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Zero-digit identity cases: output preserves letters, so verify subtitle-only non-echo.
    for (q, mode, key_len, want_out, letters, forbidden) in [
        ("gronsfeld 0 KeepMe", "enc", 1, "KeepMe", 6, &["KeepMe"][..]),
        ("gronsfeld dec 0 KeepMe", "dec", 1, "KeepMe", 6, &["KeepMe"][..]),
        ("gronsfeld 000 A", "enc", 3, "A", 1, &["000", "A"][..]),
        ("gronsfeld dec 000 A", "dec", 3, "A", 1, &["000", "A"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Gronsfeld · {mode} · key={key_len} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong gronsfeld identity output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let max_key_q = format!("gronsfeld {} A", "0".repeat(MAX_V38_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "A");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Gronsfeld · enc · key=64 · 1 letter");
    let max_text_q = format!("gronsfeld 0 {}", "A".repeat(MAX_V38_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V38_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Gronsfeld · enc · key=1 · 512 letters");
}

#[test]
fn omniray_v38_porta_reciprocal_enc_dec_case_and_non_letter_preserving_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, key_len, want_out, letters, forbidden) in [
        ("porta FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE", "enc", 13, "SYNNJSCVRNRLAHUTUKUCVRYRLANY", 28, &["FORTIFICATION", "DEFENDTHEEASTWALLOFTHECASTLE"][..]),
        ("PORTA ENCODE FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE", "enc", 13, "SYNNJSCVRNRLAHUTUKUCVRYRLANY", 28, &["FORTIFICATION", "DEFENDTHEEASTWALLOFTHECASTLE"][..]),
        ("porta dec FORTIFICATION SYNNJSCVRNRLAHUTUKUCVRYRLANY", "dec", 13, "DEFENDTHEEASTWALLOFTHECASTLE", 28, &["FORTIFICATION", "SYNNJSCVRNRLAHUTUKUCVRYRLANY"][..]),
        ("porta decode FORTIFICATION SYNNJSCVRNRLAHUTUKUCVRYRLANY", "dec", 13, "DEFENDTHEEASTWALLOFTHECASTLE", 28, &["FORTIFICATION", "SYNNJSCVRNRLAHUTUKUCVRYRLANY"][..]),
        ("porta SALT Hello, World! 2026", "enc", 4, "Qrquf, Jjiuq! 2026", 10, &["SALT", "Hello", "World"][..]),
        ("porta dec SALT Qrquf, Jjiuq! 2026", "dec", 4, "Hello, World! 2026", 10, &["SALT", "Qrquf", "Jjiuq"][..]),
        ("porta secret Arch Linux!", "enc", 6, "Wcqp Nrefj!", 9, &["secret", "Arch", "Linux"][..]),
        ("porta dec secret Wcqp Nrefj!", "dec", 6, "Arch Linux!", 9, &["secret", "Wcqp", "Nrefj"][..]),
        ("porta AB ANan", "enc", 2, "NAna", 4, &["AB", "ANan"][..]),
        ("porta YZ ANan", "enc", 2, "ZBzb", 4, &["YZ", "ANan"][..]),
        ("porta SALT café☕rust", "enc", 4, "ynxé☕ilfb", 7, &["SALT", "rust"][..]),
        ("porta OmniRay Rust + GTK4", "enc", 7, "Kbmc + OGW4", 7, &["OmniRay", "Rust", "GTK4"][..]),
        ("porta NiriDesk TopSecretMsg", "enc", 8, "AkhBsriwaQkx", 12, &["NiriDesk", "TopSecretMsg"][..]),
        ("porta M M", "enc", 1, "S", 1, &["M"][..]),
        ("porta dec M S", "dec", 1, "M", 1, &["S"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Porta · {mode} · key={key_len} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong porta output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Single-letter reciprocal wrap case (`Z` -> `z`): verify subtitle-only non-echo.
    let wrap_q = "porta Z a";
    for eval in [assert_calc_top(&model, wrap_q), assert_eq_mode_calc_top(&model, wrap_q)] {
        assert_eq!(eval.primary_output, "z");
        assert_subtitle_prefix(wrap_q, &eval, "Porta · enc · key=1 · 1 letter");
        assert_subtitle_no_echo(wrap_q, &eval, &["Z"]);
    }
    let max_key_q = format!("porta {} A", "A".repeat(MAX_V38_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "N");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Porta · enc · key=64 · 1 letter");
    let max_text_q = format!("porta A {}", "A".repeat(MAX_V38_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "N".repeat(MAX_V38_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Porta · enc · key=1 · 512 letters");
}

#[test]
fn omniray_v38_trifid_enc_dec_cube_period_and_plus_symbol_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, period, want_out, symbols, forbidden) in [
        ("trifid FELIXBALLE:5 DEFENDTHEEASTWALLOFTHECASTLE", "enc", 5, "FBFPBCLFDMDTESYEAADLGADXHRFZ", 28, &["FELIXBALLE", "DEFENDTHEEASTWALLOFTHECASTLE"][..]),
        ("TRIFID ENCODE FELIXBALLE:5 DEFENDTHEEASTWALLOFTHECASTLE", "enc", 5, "FBFPBCLFDMDTESYEAADLGADXHRFZ", 28, &["FELIXBALLE", "DEFENDTHEEASTWALLOFTHECASTLE"][..]),
        ("trifid dec FELIXBALLE:5 FBFPBCLFDMDTESYEAADLGADXHRFZ", "dec", 5, "DEFENDTHEEASTWALLOFTHECASTLE", 28, &["FELIXBALLE", "FBFPBCLFDMDTESYEAADLGADXHRFZ"][..]),
        ("trifid decode FELIXBALLE:5 FBFPBCLFDMDTESYEAADLGADXHRFZ", "dec", 5, "DEFENDTHEEASTWALLOFTHECASTLE", 28, &["FELIXBALLE", "FBFPBCLFDMDTESYEAADLGADXHRFZ"][..]),
        ("trifid FELIXBALLE DEFENDTHEEASTWALLOFTHECASTLE", "enc", 28, "FIULYECFYAERLERRLRLH+MBTRVHZ", 28, &["FELIXBALLE", "DEFENDTHEEASTWALLOFTHECASTLE"][..]),
        ("trifid dec FELIXBALLE FIULYECFYAERLERRLRLH+MBTRVHZ", "dec", 28, "DEFENDTHEEASTWALLOFTHECASTLE", 28, &["FELIXBALLE", "FIULYECFYAERLERRLRLH+MBTRVHZ"][..]),
        ("trifid EPSDUCVWYM+ZLKXNBTFGORIJHAQ:5 DEFENDTHEEASTWALLOFTHECASTLE", "enc", 5, "SUEFECPHSEGYYJIXIMFOFOCEJLRF", 28, &["EPSDUCVWYM", "DEFENDTHEEASTWALLOFTHECASTLE"][..]),
        ("trifid dec EPSDUCVWYM+ZLKXNBTFGORIJHAQ:5 SUEFECPHSEGYYJIXIMFOFOCEJLRF", "dec", 5, "DEFENDTHEEASTWALLOFTHECASTLE", 28, &["EPSDUCVWYM", "SUEFECPHSEGYYJIXIMFOFOCEJLRF"][..]),
        ("trifid CUBE+:4 Hello, World! + Rust", "enc", 4, "IIK+OYRVHWI+GUN", 15, &["CUBE+", "Hello", "World"][..]),
        ("trifid dec CUBE+:4 IIK+OYRVHWI+GUN", "dec", 4, "HELLOWORLD+RUST", 15, &["CUBE+", "IIK+OYRVHWI+GUN"][..]),
        ("trifid plus+:3 A+B+C+D", "enc", 3, "PJTPMID", 7, &["plus+", "A+B+C+D"][..]),
        ("trifid dec plus+:3 PJTPMID", "dec", 3, "A+B+C+D", 7, &["plus+", "PJTPMID"][..]),
        ("trifid SECRET:6 TopSecretMsg", "enc", 6, "ASMSMASHHPTS", 12, &["SECRET", "TopSecretMsg"][..]),
        ("trifid MONARCHY+:64 NiriDesk+", "enc", 64, "AGTRB+XVV", 9, &["MONARCHY+", "NiriDesk+"][..]),
    ] {
        let noun = if symbols == 1 { "symbol" } else { "symbols" };
        let prefix = format!("Trifid · {mode} · period={period} · {symbols} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong trifid output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Period=1 & single-symbol identity cases: check subtitle-only non-echo.
    for (q, mode, period, want_out, symbols, forbidden) in [
        ("trifid ABC+:1 Hello, World!", "enc", 1, "HELLOWORLD", 10, &["ABC+", "Hello", "World"][..]),
        ("trifid dec ABC+:1 HELLOWORLD", "dec", 1, "HELLOWORLD", 10, &["ABC+", "HELLOWORLD"][..]),
        ("trifid + +", "enc", 1, "+", 1, &["+"][..]),
        ("trifid A Z", "enc", 1, "Z", 1, &["Z"][..]),
    ] {
        let noun = if symbols == 1 { "symbol" } else { "symbols" };
        let prefix = format!("Trifid · {mode} · period={period} · {symbols} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong trifid identity output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let max_key_q = format!("trifid {} A", "+".repeat(MAX_V38_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "A");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Trifid · enc · period=1 · 1 symbol");
    let max_text_q = format!("trifid A {}", "A".repeat(MAX_V38_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V38_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Trifid · enc · period=512 · 512 symbols");
}

#[test]
fn omniray_v38_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("gronsfeld", "gronsfeld", "digits"),
        mk_test_desktop_app("porta", "porta", "tableau"),
        mk_test_desktop_app("trifid", "trifid", "cube"),
    ]);
    for bare in [
        "gronsfeld", "gronsfeld   ", "GRONSFELD",
        "porta", "porta   ", "PORTA",
        "trifid", "trifid   ", "TRIFID",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["gronsfeld", "porta", "trifid"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("gronsfeld 31415 ATTACKATDAWN", "DUXBHNBXEFZO"),
        ("porta FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE", "SYNNJSCVRNRLAHUTUKUCVRYRLANY"),
        ("trifid FELIXBALLE:5 DEFENDTHEEASTWALLOFTHECASTLE", "FBFPBCLFDMDTESYEAADLGADXHRFZ"),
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
fn omniray_v38_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "gronsfeld\u{3000}", "porta\u{00A0}", "trifid\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v38_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v38 = "A".repeat(OVERSIZED_V38_CHARS);
    let big_digits = "1".repeat(OVERSIZED_V38_KEY_CHARS);
    let big_alpha = "A".repeat(OVERSIZED_V38_KEY_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("gronsfeld {big_digits} HELLO"), format!("gronsfeld 123 {big_v38}"),
        format!("gronsfeld 123 {big_max}"),
        format!("porta {big_alpha} HELLO"), format!("porta SALT {big_v38}"),
        format!("porta SALT {big_max}"),
        format!("trifid {big_alpha} HELLO"), format!("trifid CUBE+ {big_v38}"),
        format!("trifid CUBE+ {big_max}"),
    ];
    for bad_q in [
        // gronsfeld
        "gronsfeld", "gronsfeld   ", "gronsfeld 123", "gronsfeld enc 123", "gronsfeld dec 123",
        "gronsfeld 12a HELLO", "gronsfeld +12 HELLO", "gronsfeld -12 HELLO", "gronsfeld 1.2 HELLO",
        "gronsfeld abc HELLO", "gronsfeld café HELLO", "gronsfeld 123 12345",
        "gronsfeld 123 !!!", "gronsfeld 123 你好", "gronsfeld 123 HI\u{00A0}GO",
        "gronsfeld 1\u{00A0}2 HI", "gronsfeld 1\u{202E}2 HI", "gronsfeld 123 H\u{200B}I",
        "gronsfeld \u{FEFF}123 HI", "gronsfeld \u{061C}enc 123 HI",
        "gronsfeld 123 HI\x1b", "gronsfeld 123 HI\x07", "gronsfeld 123 HI\u{0000}",
        "gronsfeld \u{009B}123 HI", "gronsfeld 123 HI\tGO", "gronsfeld 123 HI\nGO",
        // porta
        "porta", "porta   ", "porta SALT", "porta enc SALT", "porta dec SALT",
        "porta SALT1 HELLO", "porta SALT! HELLO", "porta A+B HELLO", "porta café HELLO",
        "porta 123 HELLO", "porta SALT 12345", "porta SALT !!!", "porta SALT 你好",
        "porta SALT HI\u{00A0}GO", "porta S\u{00A0}ALT HI", "porta S\u{202E}ALT HI",
        "porta SALT H\u{200B}I", "porta \u{FEFF}SALT HI", "porta \u{061C}enc SALT HI",
        "porta SALT HI\x1b", "porta SALT HI\x07", "porta SALT HI\u{0000}",
        "porta \u{009B}SALT HI", "porta SALT HI\tGO", "porta SALT HI\nGO",
        // trifid
        "trifid", "trifid   ", "trifid CUBE+", "trifid enc CUBE+", "trifid dec CUBE+",
        "trifid CUBE1 HELLO", "trifid CUBE! HELLO", "trifid café HELLO", "trifid 123 HELLO",
        "trifid :5 HELLO", "trifid CUBE+: HELLO", "trifid CUBE+:0 HELLO", "trifid CUBE+:65 HELLO",
        "trifid CUBE+:+5 HELLO", "trifid CUBE+:-5 HELLO", "trifid CUBE+:abc HELLO",
        "trifid CUBE+:5:2 HELLO", "trifid CUBE+ 12345", "trifid CUBE+ !!!",
        "trifid CUBE+ 你好", "trifid CUBE+ ---", "trifid CUBE+ HI\u{00A0}GO",
        "trifid C\u{00A0}UBE HI", "trifid C\u{202E}UBE HI", "trifid CUBE+ H\u{200B}I",
        "trifid \u{FEFF}CUBE+ HI", "trifid \u{061C}enc CUBE+ HI",
        "trifid CUBE+ HI\x1b", "trifid CUBE+ HI\x07", "trifid CUBE+ HI\u{0000}",
        "trifid \u{009B}CUBE+ HI", "trifid CUBE+ HI\tGO", "trifid CUBE+ HI\nGO",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v38 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v38 query must not emit Calc");
    }
}

#[test]
fn omniray_v38_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "gronsfeld 31415 ATTACKATDAWN", "gronsfeld dec 31415 DUXBHNBXEFZO", "gronsfeld 000 A",
        "porta FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE", "porta SALT Hello, World! 2026", "porta Z a",
        "trifid FELIXBALLE:5 DEFENDTHEEASTWALLOFTHECASTLE", "trifid CUBE+:4 Hello, World! + Rust", "trifid + +",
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
