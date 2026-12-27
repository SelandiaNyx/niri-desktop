//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v35 offline utilities (`playfair`, `railfence`, `tapcode`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo in subtitles, non-ASCII
//! whitespace non-panic behavior, malformed/Bidi/control/`\u{00A0}`/oversized rejection, and
//! `validate_single_language_copy` purity across both locales.
//!
//! ## Integration Alignment Notes (for merge with `ai09` backend)
//! - Exact subtitle prefixes (ASCII-safe `·` separator, zero raw key/text echo):
//!   - `playfair`: `Playfair · enc|dec · <n> pair(s)` (5x5 `I=J`, filler `X`, `Q` for dup/tail `X`).
//!   - `railfence`: `RailFence · enc|dec · <r> rails · <n> char(s)` (`r` in `2..=16`, UTF-8 zigzag).
//!   - `tapcode`: `TapCode · enc|dec · <n> tap(s)` (`enc`) / `TapCode · dec · <n> letter(s)` (`dec`).
//! - Caps: `512` chars per tool (`513` and `4097` rejected); `\u{00A0}`, Bidi, and controls rejected.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v35 spec cap (512 chars) + 1.
const OVERSIZED_V35_CHARS: usize = 513;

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
    assert!(eval.color.is_none(), "offline v35 tool '{query}' must not emit a color swatch");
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
fn omniray_v35_playfair_enc_dec_5x5_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, pairs, forbidden) in [
        ("playfair MONARCHY INSTRUMENTS", "enc", "GA TL MZ CL RQ XA", 6, &["MONARCHY", "INSTRUMENTS"][..]),
        ("playfair enc MONARCHY INSTRUMENTS", "enc", "GA TL MZ CL RQ XA", 6, &["MONARCHY", "INSTRUMENTS"][..]),
        ("PLAYFAIR ENCODE monarchy instruments", "enc", "GA TL MZ CL RQ XA", 6, &["monarchy", "instruments"][..]),
        ("playfair dec MONARCHY GA TL MZ CL RQ XA", "dec", "IN ST RU ME NT SX", 6, &["MONARCHY", "MZ"][..]),
        ("playfair decode MONARCHY GATLMZCLRQXA", "dec", "IN ST RU ME NT SX", 6, &["MONARCHY", "GATLMZCLRQXA"][..]),
        ("playfair MONARCHY BALLOON", "enc", "IB SU PM NA", 4, &["MONARCHY", "BALLOON"][..]),
        ("playfair dec MONARCHY IB SU PM NA", "dec", "BA LX LO ON", 4, &["MONARCHY", "IB"][..]),
        ("playfair KEY JAZZ", "enc", "NK UZ UZ", 3, &["KEY", "JAZZ"][..]),
        ("playfair MONARCHY XX", "enc", "WS WS", 2, &["MONARCHY", "XX"][..]),
        ("playfair MONARCHY X", "enc", "WS", 1, &["MONARCHY"][..]),
        ("playfair MONARCHY A", "enc", "BA", 1, &["MONARCHY"][..]),
        ("playfair MONARCHY HIDE THE GOLD", "enc", "BF CK PD FI MP BZ", 6, &["MONARCHY", "HIDE", "GOLD"][..]),
        ("playfair dec MONARCHY BF CK PD FI MP BZ", "dec", "HI DE TH EG OL DX", 6, &["MONARCHY", "BF", "PD"][..]),
    ] {
        let noun = if pairs == 1 { "pair" } else { "pairs" };
        let prefix = format!("Playfair · {mode} · {pairs} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong playfair output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "playfair SecretKey TopSecret";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_subtitle_no_echo(secret_q, &eval, &["SecretKey", "TopSecret", "Secret"]);
    }
}

#[test]
fn omniray_v35_railfence_enc_dec_utf8_zigzag_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, rails, want_out, chars, forbidden) in [
        ("railfence 3 WEAREDISCOVEREDFLEEATONCE", "enc", 3, "WECRLTEERDSOEEFEAOCAIVDEN", 25, &["WEARED", "FLEEAT"][..]),
        ("railfence enc 3 WEAREDISCOVEREDFLEEATONCE", "enc", 3, "WECRLTEERDSOEEFEAOCAIVDEN", 25, &["WEARED", "FLEEAT"][..]),
        ("RAILFENCE ENCODE 3 WEAREDISCOVEREDFLEEATONCE", "enc", 3, "WECRLTEERDSOEEFEAOCAIVDEN", 25, &["WEARED", "FLEEAT"][..]),
        ("railfence dec 3 WECRLTEERDSOEEFEAOCAIVDEN", "dec", 3, "WEAREDISCOVEREDFLEEATONCE", 25, &["WECRLT", "CAIVDEN"][..]),
        ("railfence decode 3 WECRLTEERDSOEEFEAOCAIVDEN", "dec", 3, "WEAREDISCOVEREDFLEEATONCE", 25, &["WECRLT", "CAIVDEN"][..]),
        ("railfence 2 ABCDEF", "enc", 2, "ACEBDF", 6, &["ABCDEF"][..]),
        ("railfence 4 HELLO WORLD", "enc", 4, "HWE OLORDLL", 11, &["HELLO", "WORLD"][..]),
        ("railfence dec 4 HWE OLORDLL", "dec", 4, "HELLO WORLD", 11, &["HWE", "OLORDLL"][..]),
        ("railfence 16 ABCDEFGHIJKLMNOPQR", "enc", 16, "ABCDEFGHIJKLMNROQP", 18, &["ABCDEFGHIJKLMNOPQR"][..]),
        ("railfence dec 16 ABCDEFGHIJKLMNROQP", "dec", 16, "ABCDEFGHIJKLMNOPQR", 18, &["ABCDEFGHIJKLMNROQP"][..]),
        ("railfence 2 你好世界", "enc", 2, "你世好界", 4, &["你好世界"][..]),
        ("railfence dec 2 你世好界", "dec", 2, "你好世界", 4, &["你世好界"][..]),
        ("railfence 3 café☕rust", "enc", 3, "c☕taérsfu", 9, &["café", "rust"][..]),
        ("railfence dec 3 c☕taérsfu", "dec", 3, "café☕rust", 9, &["c☕taérsfu"][..]),
        ("railfence 2 A", "enc", 2, "A", 1, &["railfence"][..]),
        ("railfence 5 HI", "enc", 5, "HI", 2, &["railfence"][..]),
    ] {
        let noun = if chars == 1 { "char" } else { "chars" };
        let prefix = format!("RailFence · {mode} · {rails} rails · {chars} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong railfence output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
}

#[test]
fn omniray_v35_tapcode_enc_dec_5x5_ck_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, count, unit_sg, unit_pl, forbidden) in [
        ("tapcode HELLO", "enc", "2,3 1,5 3,1 3,1 3,4", 5, "tap", "taps", &["HELLO", "hello"][..]),
        ("tapcode enc hello", "enc", "2,3 1,5 3,1 3,1 3,4", 5, "tap", "taps", &["hello"][..]),
        ("TAPCODE ENCODE HI MOM", "enc", "2,3 2,4 / 3,2 3,4 3,2", 5, "tap", "taps", &["HI", "MOM"][..]),
        ("tapcode CK", "enc", "1,3 1,3", 2, "tap", "taps", &["CK"][..]),
        ("tapcode A", "enc", "1,1", 1, "tap", "taps", &["tapcode"][..]),
        ("tapcode Z", "enc", "5,5", 1, "tap", "taps", &["tapcode"][..]),
        ("tapcode dec 2,3 1,5 3,1 3,1 3,4", "dec", "HELLO", 5, "letter", "letters", &["2,3", "3,4"][..]),
        ("tapcode decode 23 15 31 31 34", "dec", "HELLO", 5, "letter", "letters", &["23", "34"][..]),
        ("tapcode dec 2,3 2,4 / 3,2 3,4 3,2", "dec", "HI MOM", 5, "letter", "letters", &["2,3", "3,2"][..]),
        ("tapcode dec 23 24 / 32 34 32", "dec", "HI MOM", 5, "letter", "letters", &["23", "32"][..]),
        ("tapcode dec 1,3", "dec", "C", 1, "letter", "letters", &["1,3"][..]),
        ("tapcode dec 1,3 13", "dec", "CC", 2, "letter", "letters", &["1,3", "13"][..]),
    ] {
        let noun = if count == 1 { unit_sg } else { unit_pl };
        let prefix = format!("TapCode · {mode} · {count} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong tapcode output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "tapcode SECRET";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["SECRET", "secret"]);
    }
}

#[test]
fn omniray_v35_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("playfair", "playfair", "digraph"),
        mk_test_desktop_app("railfence", "railfence", "zigzag"),
        mk_test_desktop_app("tapcode", "tapcode", "polybius"),
    ]);
    for bare in [
        "playfair", "playfair   ", "PLAYFAIR",
        "railfence", "railfence   ", "RAILFENCE",
        "tapcode", "tapcode   ", "TAPCODE",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["playfair", "railfence", "tapcode"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("playfair MONARCHY INSTRUMENTS", "GA TL MZ CL RQ XA"),
        ("railfence 3 WEAREDISCOVEREDFLEEATONCE", "WECRLTEERDSOEEFEAOCAIVDEN"),
        ("tapcode HELLO", "2,3 1,5 3,1 3,1 3,4"),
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
fn omniray_v35_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "playfair\u{3000}", "railfence\u{00A0}", "tapcode\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v35_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v35 = "A".repeat(OVERSIZED_V35_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("playfair {big_v35} HELLO"), format!("playfair MONARCHY {big_v35}"),
        format!("playfair MONARCHY {big_max}"),
        format!("railfence 3 {big_v35}"), format!("railfence 3 {big_max}"),
        format!("tapcode {big_v35}"), format!("tapcode {big_max}"),
    ];
    for bad_q in [
        // playfair
        "playfair", "playfair   ", "playfair MONARCHY", "playfair enc MONARCHY",
        "playfair 123 HELLO", "playfair --- HELLO", "playfair MONARCHY HI1",
        "playfair MONARCHY HI!", "playfair MONARCHY café",
        "playfair dec MONARCHY ABC", "playfair dec MONARCHY 1234",
        "playfair MONARCHY HI\u{00A0}GO", "playfair MO\u{00A0}N HI",
        "playfair M\u{202E}ON HI", "playfair MON H\u{200B}I",
        "playfair \u{FEFF}MON HI", "playfair \u{061C}enc MON HI",
        "playfair MON HI\x1b", "playfair MON HI\x07",
        "playfair MON HI\u{0000}", "playfair \u{009B}MON HI",
        // railfence
        "railfence", "railfence   ", "railfence 3", "railfence 3   ",
        "railfence 0 ABC", "railfence 1 ABC", "railfence 17 ABC",
        "railfence -3 ABC", "railfence +3 ABC", "railfence abc ABC",
        "railfence 2.5 ABC", "railfence enc 3", "railfence dec 3",
        "railfence 3 HE\u{00A0}LLO", "railfence 3\u{00A0}HELLO",
        "railfence 3 HE\u{202E}LLO", "railfence 3 HE\u{200B}LLO",
        "railfence \u{FEFF}3 HELLO", "railfence \u{061C}dec 3 ACEBDF",
        "railfence 3 HELLO\x1b", "railfence 3 HELLO\x07",
        "railfence 3 HELLO\u{0000}", "railfence \u{009B}3 HELLO",
        // tapcode
        "tapcode", "tapcode   ", "tapcode enc", "tapcode dec",
        "tapcode HI1", "tapcode HI!", "tapcode café",
        "tapcode dec 0,1", "tapcode dec 1,6", "tapcode dec 6,1",
        "tapcode dec 123", "tapcode dec 1", "tapcode dec 1,2,3",
        "tapcode HI\u{00A0}MOM", "tapcode dec 1,1\u{00A0}1,2",
        "tapcode HE\u{202E}LLO", "tapcode HE\u{200B}LLO",
        "tapcode \u{FEFF}HELLO", "tapcode \u{061C}dec 1,1",
        "tapcode HELLO\x1b", "tapcode dec 1,1\x07",
        "tapcode HELLO\u{0000}", "tapcode \u{009B}HELLO",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v35 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v35 query must not emit Calc");
    }
}

#[test]
fn omniray_v35_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "playfair MONARCHY INSTRUMENTS", "playfair dec MONARCHY GA TL MZ CL RQ XA",
        "playfair MONARCHY X", "railfence 3 WEAREDISCOVEREDFLEEATONCE",
        "railfence dec 3 WECRLTEERDSOEEFEAOCAIVDEN", "railfence 2 A",
        "tapcode HELLO", "tapcode HI MOM",
        "tapcode dec 2,3 1,5 3,1 3,1 3,4", "tapcode dec 1,3",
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
