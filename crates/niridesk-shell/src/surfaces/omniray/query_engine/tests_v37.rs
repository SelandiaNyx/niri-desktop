//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v37 offline utilities (`scytale`, `bifid`, `autokey`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo in subtitles, non-ASCII
//! whitespace non-panic behavior, malformed/Bidi/control/`\u{00A0}`/oversized rejection, and
//! `validate_single_language_copy` purity across both locales.
//!
//! ## Integration Alignment Notes (for merge with `ak09` backend)
//! - Exact subtitle prefixes (ASCII-safe `·` separator, zero raw key/text echo):
//!   - `scytale`: `Scytale · enc|dec · cols=<c> · <n> char(s)` (`cols` in `2..=64`, ragged bijective).
//!   - `bifid`: `Bifid · enc|dec · period=<p> · <n> letter(s)` (5×5 `I=J`, optional `:period` `1..=64`).
//!   - `autokey`: `Autokey · enc|dec · key=<klen> · <n> letter(s)` (ASCII alpha key `1..=64`).
//! - Caps: `512` chars per text payload (`513` and `4097` rejected); `bifid`/`autokey` keys `1..=64`
//!   ASCII letters; `\u{00A0}`, Bidi, and controls rejected.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v37 spec caps: text payload 512 chars (+1), bifid/autokey key 64 chars (+1).
const MAX_V37_TEXT_CHARS: usize = 512;
const OVERSIZED_V37_CHARS: usize = 513;
const MAX_V37_KEY_CHARS: usize = 64;
const OVERSIZED_V37_KEY_CHARS: usize = 65;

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
    assert!(eval.color.is_none(), "offline v37 tool '{query}' must not emit a color swatch");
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
fn omniray_v37_scytale_enc_dec_bijective_ragged_and_unicode_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, cols, want_out, chars, forbidden) in [
        ("scytale 5 IAMHURTVERYBADLYHELP", "enc", 5, "IRYYATBHMVAEHEDLURLP", 20, &["IAMHURT", "VERYBAD", "HELP"][..]),
        ("SCYTALE ENCODE 5 IAMHURTVERYBADLYHELP", "enc", 5, "IRYYATBHMVAEHEDLURLP", 20, &["IAMHURT", "VERYBAD"][..]),
        ("scytale dec 5 IRYYATBHMVAEHEDLURLP", "dec", 5, "IAMHURTVERYBADLYHELP", 20, &["IRYYAT", "LURLP"][..]),
        ("scytale decode 5 IRYYATBHMVAEHEDLURLP", "dec", 5, "IAMHURTVERYBADLYHELP", 20, &["IRYYAT", "LURLP"][..]),
        ("scytale 3 HELPMEOBIWANKNOW", "enc", 3, "HPOWKWEMBANLEINO", 16, &["HELPME", "OBIWAN"][..]),
        ("scytale dec 3 HPOWKWEMBANLEINO", "dec", 3, "HELPMEOBIWANKNOW", 16, &["HPOWKW", "LEINO"][..]),
        ("scytale 4 DEFENDTHEEASTWALL", "enc", 4, "DNETLEDEWFTAAEHSL", 17, &["DEFEND", "EASTWALL"][..]),
        ("scytale dec 4 DNETLEDEWFTAAEHSL", "dec", 4, "DEFENDTHEEASTWALL", 17, &["DNETLE", "AEHSL"][..]),
        ("scytale 2 ABCDEF", "enc", 2, "ACEBDF", 6, &["ABCDEF"][..]),
        ("scytale 2 ABCDE", "enc", 2, "ACEBD", 5, &["ABCDE"][..]),
        ("scytale dec 2 ACEBD", "dec", 2, "ABCDE", 5, &["ACEBD"][..]),
        ("scytale 4 Hello, World!", "enc", 4, "Hoo!e,rl llWd", 13, &["Hello", "World"][..]),
        ("scytale dec 4 Hoo!e,rl llWd", "dec", 4, "Hello, World!", 13, &["Hoo!", "llWd"][..]),
        ("scytale 3 你好世界!", "enc", 3, "你界好!世", 5, &["你好世界"][..]),
        ("scytale dec 3 你界好!世", "dec", 3, "你好世界!", 5, &["你界好"][..]),
        ("scytale 3 café☕rust", "enc", 3, "céua☕sfrt", 9, &["café", "rust"][..]),
        ("scytale dec 3 céua☕sfrt", "dec", 3, "café☕rust", 9, &["céua", "sfrt"][..]),
    ] {
        let noun = if chars == 1 { "char" } else { "chars" };
        let prefix = format!("Scytale · {mode} · cols={cols} · {chars} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong scytale output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Single char & len < cols identity cases: check subtitle-only non-echo.
    for (q, mode, cols, want_out, chars, forbidden) in [
        ("scytale 5 HI", "enc", 5, "HI", 2, &["HI"][..]),
        ("scytale 2 A", "enc", 2, "A", 1, &["A"][..]),
        ("scytale 64 NiriDesk", "enc", 64, "NiriDesk", 8, &["NiriDesk", "Niri", "Desk"][..]),
        ("scytale dec 64 NiriDesk", "dec", 64, "NiriDesk", 8, &["NiriDesk", "Niri", "Desk"][..]),
    ] {
        let noun = if chars == 1 { "char" } else { "chars" };
        let prefix = format!("Scytale · {mode} · cols={cols} · {chars} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong scytale output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let max_in = "A".repeat(MAX_V37_TEXT_CHARS);
    for cols in [2usize, 64usize] {
        let max_q = format!("scytale {cols} {max_in}");
        let max_eval = assert_calc_top(&model, &max_q);
        assert_eq!(max_eval.primary_output, max_in);
        assert_subtitle_prefix(&max_q, &max_eval, &format!("Scytale · enc · cols={cols} · 512 chars"));
    }
}

#[test]
fn omniray_v37_bifid_enc_dec_5x5_period_and_ij_merge_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, period, want_out, letters, forbidden) in [
        ("bifid BGWKZPNDSIOAXEFCLUMTHYVQR FLEEATONCE", "enc", 10, "EXEAUYMIGK", 10, &["BGWKZ", "FLEEATONCE"][..]),
        ("BIFID ENCODE BGWKZPNDSIOAXEFCLUMTHYVQR FLEEATONCE", "enc", 10, "EXEAUYMIGK", 10, &["BGWKZ", "FLEEATONCE"][..]),
        ("bifid dec BGWKZPNDSIOAXEFCLUMTHYVQR EXEAUYMIGK", "dec", 10, "FLEEATONCE", 10, &["BGWKZ", "EXEAUYMIGK"][..]),
        ("bifid decode BGWKZPNDSIOAXEFCLUMTHYVQR EXEAUYMIGK", "dec", 10, "FLEEATONCE", 10, &["BGWKZ", "EXEAUYMIGK"][..]),
        ("bifid BGWKZPNDSIOAXEFCLUMTHYVQR:5 FLEEATONCE", "enc", 5, "EXFSLUSFGK", 10, &["BGWKZ", "FLEEATONCE"][..]),
        ("bifid dec BGWKZPNDSIOAXEFCLUMTHYVQR:5 EXFSLUSFGK", "dec", 5, "FLEEATONCE", 10, &["BGWKZ", "EXFSLUSFGK"][..]),
        (
            "bifid ABCDEFGHIKLMNOPQRSTUVWXYZ DEFENDTHEEASTWALLOFTHECASTLE",
            "enc",
            28,
            "AFLRADUCNIFATLUEOSZCRADDPLOE",
            28,
            &["DEFENDTHEEASTWALLOFTHECASTLE"][..],
        ),
        (
            "bifid dec ABCDEFGHIKLMNOPQRSTUVWXYZ:5 AFOVXDFDSZDUAOFNMQDDFASXCSDE",
            "dec",
            5,
            "DEFENDTHEEASTWALLOFTHECASTLE",
            28,
            &["AFOVXDFDSZDUAOFNMQDDFASXCSDE"][..],
        ),
        ("bifid KEY Hello, World!", "enc", 10, "CMONLVDWWD", 10, &["KEY", "Hello", "World"][..]),
        ("bifid KEY:4 Jazz Juice", "enc", 4, "IZAZOLKKE", 9, &["KEY", "Jazz", "Juice"][..]),
        ("bifid dec KEY:4 IZAZOLKKE", "dec", 4, "IAZZIUICE", 9, &["KEY", "IZAZOLKKE"][..]),
        ("bifid JAZZ:3 JUMP", "enc", 3, "CKZP", 4, &["JAZZ", "JUMP"][..]),
        ("bifid dec JAZZ:3 CKZP", "dec", 3, "IUMP", 4, &["JAZZ", "CKZP"][..]),
        ("bifid MONARCHY:64 RUST", "enc", 64, "RSUT", 4, &["MONARCHY", "RUST"][..]),
        ("bifid SecretKey:5 TopSecretMsg", "enc", 5, "RMTIESSONUCE", 12, &["SecretKey", "TopSecretMsg", "Secret"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Bifid · {mode} · period={period} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong bifid output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Period=1 & single-letter cases preserve letters in output: check subtitle-only non-echo.
    let p1_q = "bifid KEY:1 Hello, World!";
    for eval in [assert_calc_top(&model, p1_q), assert_eq_mode_calc_top(&model, p1_q)] {
        assert_eq!(eval.primary_output, "HELLOWORLD");
        assert_subtitle_prefix(p1_q, &eval, "Bifid · enc · period=1 · 10 letters");
        assert_subtitle_no_echo(p1_q, &eval, &["KEY", "Hello", "World"]);
    }
    let one_q = "bifid A Z";
    for eval in [assert_calc_top(&model, one_q), assert_eq_mode_calc_top(&model, one_q)] {
        assert_eq!(eval.primary_output, "Z");
        assert_subtitle_prefix(one_q, &eval, "Bifid · enc · period=1 · 1 letter");
        assert_subtitle_no_echo(one_q, &eval, &["Z"]);
    }
    let max_key_q = format!("bifid {} A", "A".repeat(MAX_V37_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "A");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Bifid · enc · period=1 · 1 letter");
    let max_text_q = format!("bifid A {}", "A".repeat(MAX_V37_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V37_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Bifid · enc · period=512 · 512 letters");
}

#[test]
fn omniray_v37_autokey_enc_dec_case_and_non_letter_preserving_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, key_len, want_out, letters, forbidden) in [
        ("autokey QUEENLY ATTACKATDAWN", "enc", 7, "QNXEPVYTWTWP", 12, &["QUEENLY", "ATTACKATDAWN"][..]),
        ("AUTOKEY ENCODE QUEENLY ATTACKATDAWN", "enc", 7, "QNXEPVYTWTWP", 12, &["QUEENLY", "ATTACKATDAWN"][..]),
        ("autokey dec QUEENLY QNXEPVYTWTWP", "dec", 7, "ATTACKATDAWN", 12, &["QUEENLY", "QNXEPVYTWTWP"][..]),
        ("autokey decode QUEENLY QNXEPVYTWTWP", "dec", 7, "ATTACKATDAWN", 12, &["QUEENLY", "QNXEPVYTWTWP"][..]),
        (
            "autokey FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE",
            "enc",
            13,
            "ISWXVIBJEXIGGZEQPBIMOIGAKMHE",
            28,
            &["FORTIFICATION", "DEFENDTHEEASTWALLOFTHECASTLE"][..],
        ),
        (
            "autokey dec FORTIFICATION ISWXVIBJEXIGGZEQPBIMOIGAKMHE",
            "dec",
            13,
            "DEFENDTHEEASTWALLOFTHECASTLE",
            28,
            &["FORTIFICATION", "ISWXVIBJEXIGGZEQPBIMOIGAKMHE"][..],
        ),
        ("autokey KEY Hello, World! 2026", "enc", 3, "Rijss, Hzfhr! 2026", 10, &["KEY", "Hello", "World"][..]),
        ("autokey dec KEY Rijss, Hzfhr! 2026", "dec", 3, "Hello, World! 2026", 10, &["KEY", "Rijss", "Hzfhr"][..]),
        ("autokey key Arch Linux!", "enc", 3, "Kvah Ckuff!", 9, &["Arch", "Linux"][..]),
        ("autokey dec key Kvah Ckuff!", "dec", 3, "Arch Linux!", 9, &["Kvah", "Ckuff"][..]),
        ("autokey Z a", "enc", 1, "z", 1, &["Z"][..]),
        ("autokey OmniRay Rust + GTK4", "enc", 7, "Fgfb + XTI4", 7, &["OmniRay", "Rust", "GTK4"][..]),
        ("autokey SecretWord TopSecret", "enc", 10, "LsrJivnsk", 9, &["SecretWord", "TopSecret", "Secret"][..]),
        ("autokey A KeepMe", "enc", 1, "KoitBq", 6, &["KeepMe"][..]),
        ("autokey dec A KoitBq", "dec", 1, "KeepMe", 6, &["KoitBq"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Autokey · {mode} · key={key_len} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong autokey output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Single-letter wrap-around case: verify subtitle never echoes raw key or plaintext.
    let wrap_q = "autokey Z z";
    for eval in [assert_calc_top(&model, wrap_q), assert_eq_mode_calc_top(&model, wrap_q)] {
        assert_eq!(eval.primary_output, "y");
        assert_subtitle_prefix(wrap_q, &eval, "Autokey · enc · key=1 · 1 letter");
        assert_subtitle_no_echo(wrap_q, &eval, &["Z", "z"]);
    }
    let max_key_q = format!("autokey {} A", "A".repeat(MAX_V37_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "A");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Autokey · enc · key=64 · 1 letter");
    let max_text_q = format!("autokey A {}", "A".repeat(MAX_V37_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V37_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Autokey · enc · key=1 · 512 letters");
}

#[test]
fn omniray_v37_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("scytale", "scytale", "cylinder"),
        mk_test_desktop_app("bifid", "bifid", "polybius"),
        mk_test_desktop_app("autokey", "autokey", "tabula"),
    ]);
    for bare in [
        "scytale", "scytale   ", "SCYTALE",
        "bifid", "bifid   ", "BIFID",
        "autokey", "autokey   ", "AUTOKEY",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["scytale", "bifid", "autokey"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("scytale 5 IAMHURTVERYBADLYHELP", "IRYYATBHMVAEHEDLURLP"),
        ("bifid BGWKZPNDSIOAXEFCLUMTHYVQR FLEEATONCE", "EXEAUYMIGK"),
        ("autokey QUEENLY ATTACKATDAWN", "QNXEPVYTWTWP"),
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
fn omniray_v37_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "scytale\u{3000}", "bifid\u{00A0}", "autokey\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v37_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v37 = "A".repeat(OVERSIZED_V37_CHARS);
    let big_key = "A".repeat(OVERSIZED_V37_KEY_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("scytale 4 {big_v37}"), format!("scytale 4 {big_max}"),
        format!("bifid {big_key} HELLO"), format!("bifid KEY {big_v37}"),
        format!("bifid KEY {big_max}"),
        format!("autokey {big_key} HELLO"), format!("autokey KEY {big_v37}"),
        format!("autokey KEY {big_max}"),
    ];
    for bad_q in [
        // scytale
        "scytale", "scytale   ", "scytale 4", "scytale enc 4", "scytale dec 4",
        "scytale 0 ABC", "scytale 1 ABC", "scytale 65 ABC", "scytale +3 ABC",
        "scytale -3 ABC", "scytale abc ABC", "scytale 3.0 ABC",
        "scytale 4 HI\u{00A0}GO", "scytale 4 HE\u{202E}LLO", "scytale 4 HE\u{200B}LLO",
        "scytale \u{FEFF}4 HELLO", "scytale \u{061C}enc 4 HELLO",
        "scytale 4 HELLO\x1b", "scytale 4 HELLO\x07", "scytale 4 HELLO\u{0000}",
        "scytale \u{009B}4 HELLO", "scytale 4 HI\tGO", "scytale 4 HI\nGO",
        // bifid
        "bifid", "bifid   ", "bifid KEY", "bifid enc KEY", "bifid dec KEY",
        "bifid KEY1 HELLO", "bifid KEY! HELLO", "bifid café HELLO", "bifid 123 HELLO",
        "bifid :5 HELLO", "bifid KEY: HELLO", "bifid KEY:0 HELLO", "bifid KEY:65 HELLO",
        "bifid KEY:+5 HELLO", "bifid KEY:-5 HELLO", "bifid KEY:abc HELLO", "bifid KEY:5:2 HELLO",
        "bifid KEY 12345", "bifid KEY !!!", "bifid KEY 你好",
        "bifid KEY HI\u{00A0}GO", "bifid K\u{00A0}EY HI",
        "bifid K\u{202E}EY HI", "bifid KEY H\u{200B}I",
        "bifid \u{FEFF}KEY HI", "bifid \u{061C}enc KEY HI",
        "bifid KEY HI\x1b", "bifid KEY HI\x07", "bifid KEY HI\u{0000}",
        "bifid \u{009B}KEY HI", "bifid KEY HI\tGO", "bifid KEY HI\nGO",
        // autokey
        "autokey", "autokey   ", "autokey KEY", "autokey enc KEY", "autokey dec KEY",
        "autokey KEY1 HELLO", "autokey KEY! HELLO", "autokey café HELLO", "autokey 123 HELLO",
        "autokey KEY 12345", "autokey KEY !!!", "autokey KEY 你好",
        "autokey KEY HI\u{00A0}GO", "autokey K\u{00A0}EY HI",
        "autokey K\u{202E}EY HI", "autokey KEY H\u{200B}I",
        "autokey \u{FEFF}KEY HI", "autokey \u{061C}enc KEY HI",
        "autokey KEY HI\x1b", "autokey KEY HI\x07", "autokey KEY HI\u{0000}",
        "autokey \u{009B}KEY HI", "autokey KEY HI\tGO", "autokey KEY HI\nGO",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v37 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v37 query must not emit Calc");
    }
}

#[test]
fn omniray_v37_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "scytale 5 IAMHURTVERYBADLYHELP", "scytale dec 5 IRYYATBHMVAEHEDLURLP", "scytale 2 A",
        "bifid BGWKZPNDSIOAXEFCLUMTHYVQR FLEEATONCE", "bifid KEY:5 Hello, World!", "bifid A Z",
        "autokey QUEENLY ATTACKATDAWN", "autokey KEY Hello, World! 2026", "autokey Z a",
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
