//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v39 offline utilities (`adfgvx`, `nihilist`, `columnar`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo in subtitles, non-ASCII
//! whitespace non-panic behavior, malformed/Bidi/control/`\u{00A0}`/oversized rejection, and
//! `validate_single_language_copy` purity across both locales.
//!
//! ## Integration Alignment Notes (for merge with `am09` backend)
//! - Exact subtitle prefixes (ASCII-safe `·` separator, zero raw key/text echo):
//!   - `adfgvx`: `ADFGVX · enc|dec · key=<tlen> · <n> char(s)` (6×6 square over `A..=Z0..=9`, headers `A,D,F,G,V,X`).
//!   - `nihilist`: `Nihilist · enc|dec · key=<nlen> · <n> letter(s)` (5×5 `I=J` square `11..=55`, repeating `nkey`).
//!   - `columnar`: `Columnar · enc|dec · cols=<klen> · <n> char(s)` (bijective ragged transposition over `Vec<char>`).
//! - Caps: `512` chars per text payload (`513` and `4097` rejected); `sqkey`/`nkey`/`columnar` key
//!   `<= 64` chars, `adfgvx` `tkey` `2..=32` ASCII alpha; `\u{00A0}`, Bidi, and controls rejected.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v39 spec caps: text payload 512 chars (+1), keys 64 chars (+1), ADFGVX tkey 32 (+1).
const MAX_V39_TEXT_CHARS: usize = 512;
const OVERSIZED_V39_CHARS: usize = 513;
const MAX_V39_KEY_CHARS: usize = 64;
const OVERSIZED_V39_KEY_CHARS: usize = 65;
const MAX_ADFGVX_TKEY_CHARS: usize = 32;
const OVERSIZED_ADFGVX_TKEY_CHARS: usize = 33;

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
    assert!(eval.color.is_none(), "offline v39 tool '{query}' must not emit a color swatch");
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
fn omniray_v39_adfgvx_enc_dec_square_transposition_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, tkey_len, want_out, count, forbidden) in [
        ("adfgvx NA1C3H8TB2OME5WRPD4F6G7I9J0KLQSUVXYZ:PRIVACY ATTACKAT1200AM", "enc", 7, "DGDDDAGDDGAFADDFDADVDVFAADVX", 14, &["PRIVACY", "ATTACKAT1200AM"][..]),
        ("ADFGVX ENCODE NA1C3H8TB2OME5WRPD4F6G7I9J0KLQSUVXYZ:PRIVACY ATTACKAT1200AM", "enc", 7, "DGDDDAGDDGAFADDFDADVDVFAADVX", 14, &["PRIVACY", "ATTACKAT1200AM"][..]),
        ("adfgvx dec NA1C3H8TB2OME5WRPD4F6G7I9J0KLQSUVXYZ:PRIVACY DGDDDAGDDGAFADDFDADVDVFAADVX", "dec", 7, "ATTACKAT1200AM", 14, &["PRIVACY", "DGDDDAGDDGAFADDFDADVDVFAADVX"][..]),
        ("adfgvx decode NA1C3H8TB2OME5WRPD4F6G7I9J0KLQSUVXYZ:PRIVACY   dgdddagddgafaddfdadvdvfaadvx  ", "dec", 7, "ATTACKAT1200AM", 14, &["PRIVACY", "dgdddagddgafaddfdadvdvfaadvx"][..]),
        ("adfgvx PRIVACY:CARGO attack at 1200am!", "enc", 5, "VAFVFFAGFGVVGAVVFGXGVAGVAGVV", 14, &["PRIVACY", "CARGO", "attack", "1200am"][..]),
        ("adfgvx dec PRIVACY:CARGO VAFVFFAGFGVVGAVVFGXGVAGVAGVV", "dec", 5, "ATTACKAT1200AM", 14, &["PRIVACY", "CARGO", "VAFVFFAGFGVVGAVVFGXGVAGVAGVV"][..]),
        ("adfgvx NACHTBOMBER:GEHEIM HELLO2026", "enc", 6, "GVFFAVAFVDDVFVXVVF", 9, &["NACHTBOMBER", "GEHEIM", "HELLO2026"][..]),
        ("adfgvx dec NACHTBOMBER:GEHEIM GVFFAVAFVDDVFVXVVF", "dec", 6, "HELLO2026", 9, &["NACHTBOMBER", "GEHEIM", "GVFFAVAFVDDVFVXVVF"][..]),
        ("adfgvx phqgmeaylnofdxkrcvszwbuti0123456789j:aA Z9!", "enc", 2, "GXDV", 2, &["phqgmeaylnofdxkrcvszwbuti0123456789j", "aA", "Z9"][..]),
        ("adfgvx dec phqgmeaylnofdxkrcvszwbuti0123456789j:aA gxdv", "dec", 2, "Z9", 2, &["phqgmeaylnofdxkrcvszwbuti0123456789j", "aA", "gxdv"][..]),
        ("adfgvx NiriDesk2026:OmniRay Arch Linux + GTK4", "enc", 7, "AAFFAFXVFXDAXVADGGVFDFDFAG", 13, &["NiriDesk2026", "OmniRay", "Arch", "Linux", "GTK4"][..]),
        ("adfgvx KEY1:ABBA café☕42", "enc", 4, "DDVVAAFVAX", 5, &["KEY1", "ABBA", "caf", "42"][..]),
        ("adfgvx dec KEY1:ABBA DDVVAAFVAX", "dec", 4, "CAF42", 5, &["KEY1", "ABBA", "DDVVAAFVAX"][..]),
        ("adfgvx 0123456789:ABCDE Z", "enc", 5, "XX", 1, &["0123456789", "ABCDE"][..]),
        ("adfgvx dec 0123456789:ABCDE   xx  ", "dec", 5, "Z", 1, &["0123456789", "ABCDE", "xx"][..]),
        ("adfgvx SECRET:ZY Rust2026", "enc", 2, "GFAVVFVFAGAAVVVX", 8, &["SECRET", "ZY", "Rust2026"][..]),
    ] {
        let noun = if count == 1 { "char" } else { "chars" };
        let prefix = format!("ADFGVX · {mode} · key={tkey_len} · {count} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong adfgvx output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let max_key_q = format!("adfgvx {}:{} A", "A".repeat(MAX_V39_KEY_CHARS), "Z".repeat(MAX_ADFGVX_TKEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "AA");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "ADFGVX · enc · key=32 · 1 char");
    let max_text_q = format!("adfgvx A:BA {}", "A".repeat(MAX_V39_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V39_TEXT_CHARS * 2));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "ADFGVX · enc · key=2 · 512 chars");
}

#[test]
fn omniray_v39_nihilist_enc_dec_polybius_ij_and_spacing_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, nkey_len, want_out, letters, forbidden) in [
        ("nihilist ZEBRAS:RUSSIAN DYNAMITEWINTERPALACE", "enc", 7, "37 106 62 36 67 47 86 26 104 53 62 77 27 55 57 66 55 36 54 27", 20, &["ZEBRAS", "RUSSIAN", "DYNAMITEWINTERPALACE"][..]),
        ("NIHILIST ENCODE ZEBRAS:RUSSIAN DYNAMITEWINTERPALACE", "enc", 7, "37 106 62 36 67 47 86 26 104 53 62 77 27 55 57 66 55 36 54 27", 20, &["ZEBRAS", "RUSSIAN", "DYNAMITEWINTERPALACE"][..]),
        ("nihilist dec ZEBRAS:RUSSIAN 37 106 62 36 67 47 86 26 104 53 62 77 27 55 57 66 55 36 54 27", "dec", 7, "DYNAMITEWINTERPALACE", 20, &["ZEBRAS", "RUSSIAN", "37 106 62"][..]),
        ("nihilist decode ZEBRAS:RUSSIAN   37  106 62 36 67 47 86 26 104 53 62 77 27 55 57 66 55 36 54 27  ", "dec", 7, "DYNAMITEWINTERPALACE", 20, &["ZEBRAS", "RUSSIAN", "37  106"][..]),
        ("nihilist JACK:JUMPER JAZZ + JINX!", "enc", 6, "22 57 87 90 33 53 44 98", 8, &["JACK", "JUMPER", "JAZZ", "JINX"][..]),
        ("nihilist dec JACK:JUMPER 22 57 87 90 33 53 44 98", "dec", 6, "IAZZIINX", 8, &["JACK", "JUMPER", "22 57 87"][..]),
        ("nihilist SECRET:CODE Hello, World! 2026", "enc", 4, "44 54 57 46 55 94 65 26 47 65", 10, &["SECRET", "CODE", "Hello", "World"][..]),
        ("nihilist dec SECRET:CODE 44 54 57 46 55 94 65 26 47 65", "dec", 4, "HELLOWORLD", 10, &["SECRET", "CODE", "44 54 57"][..]),
        ("nihilist NiriDesk:OmniRay Arch Linux café☕", "enc", 7, "64 48 36 45 47 35 65 86 88 36 35 44", 12, &["NiriDesk", "OmniRay", "Arch", "Linux", "caf"][..]),
        ("nihilist KEYWORD:AB TopSecretMsg", "enc", 2, "74 39 66 69 35 49 44 36 74 65 68 56", 12, &["KEYWORD", "TopSecretMsg"][..]),
        ("nihilist POLYBIUS:KEY I", "enc", 3, "62", 1, &["POLYBIUS", "KEY"][..]),
        ("nihilist dec POLYBIUS:KEY 62", "dec", 3, "I", 1, &["POLYBIUS", "KEY", "62"][..]),
        ("nihilist ALPHA:Z J", "enc", 1, "86", 1, &["ALPHA"][..]),
        ("nihilist dec ALPHA:Z 86", "dec", 1, "I", 1, &["ALPHA", "86"][..]),
    ] {
        let noun = if letters == 1 { "letter" } else { "letters" };
        let prefix = format!("Nihilist · {mode} · key={nkey_len} · {letters} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong nihilist output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let max_key = "A".repeat(MAX_V39_KEY_CHARS);
    let max_key_q = format!("nihilist {max_key}:{max_key} A");
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "22");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Nihilist · enc · key=64 · 1 letter");
    let max_text_q = format!("nihilist A:A {}", "A".repeat(MAX_V39_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    let want_512 = std::iter::repeat_n("22", MAX_V39_TEXT_CHARS).collect::<Vec<_>>().join(" ");
    assert_eq!(max_text_eval.primary_output, want_512);
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Nihilist · enc · key=1 · 512 letters");
}

#[test]
fn omniray_v39_columnar_enc_dec_unicode_ragged_and_stable_sort_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, cols, want_out, count, forbidden) in [
        ("columnar ZEBRAS WEAREDISCOVEREDFLEEATONCE", "enc", 6, "EVLNACDTESEAROFODEECWIREE", 25, &["ZEBRAS", "WEAREDISCOVEREDFLEEATONCE"][..]),
        ("COLUMNAR ENCODE ZEBRAS WEAREDISCOVEREDFLEEATONCE", "enc", 6, "EVLNACDTESEAROFODEECWIREE", 25, &["ZEBRAS", "WEAREDISCOVEREDFLEEATONCE"][..]),
        ("columnar dec ZEBRAS EVLNACDTESEAROFODEECWIREE", "dec", 6, "WEAREDISCOVEREDFLEEATONCE", 25, &["ZEBRAS", "EVLNACDTESEAROFODEECWIREE"][..]),
        ("columnar decode ZEBRAS EVLNACDTESEAROFODEECWIREE", "dec", 6, "WEAREDISCOVEREDFLEEATONCE", 25, &["ZEBRAS", "EVLNACDTESEAROFODEECWIREE"][..]),
        ("columnar TOMATO Hello, World!", "enc", 6, "lrloeW,dH !ol", 13, &["TOMATO", "Hello", "World"][..]),
        ("columnar dec TOMATO lrloeW,dH !ol", "dec", 6, "Hello, World!", 13, &["TOMATO", "lrloeW,dH !ol"][..]),
        ("columnar a1B0 NiriDesk·Rust!", "enc", 4, "iksieR!ND·trsu", 14, &["a1B0", "NiriDesk"][..]),
        ("columnar dec a1B0 iksieR!ND·trsu", "dec", 4, "NiriDesk·Rust!", 14, &["a1B0", "iksieR!ND"][..]),
        ("columnar ZEBRA 1234567890", "enc", 5, "5038274916", 10, &["ZEBRA", "1234567890"][..]),
        ("columnar dec ZEBRA 5038274916", "dec", 5, "1234567890", 10, &["ZEBRA", "5038274916"][..]),
        ("columnar CAB 你好世界☕🦀", "enc", 3, "好☕世🦀你界", 6, &["CAB", "你好世界"][..]),
        ("columnar dec CAB 好☕世🦀你界", "dec", 3, "你好世界☕🦀", 6, &["CAB", "好☕世🦀你界"][..]),
        ("columnar AaBb café+rust", "enc", 4, "c+tarfués", 9, &["AaBb", "café"][..]),
        ("columnar dec AaBb c+tarfués", "dec", 4, "café+rust", 9, &["AaBb", "c+tarfués"][..]),
        ("columnar ZEBRAS HI", "enc", 6, "IH", 2, &["ZEBRAS", "HI"][..]),
        ("columnar dec ZEBRAS IH", "dec", 6, "HI", 2, &["ZEBRAS", "IH"][..]),
        ("columnar KEY2 ABCDEFGHIJKL", "enc", 4, "DHLBFJAEICGK", 12, &["KEY2", "ABCDEFGHIJKL"][..]),
        ("columnar dec KEY2 DHLBFJAEICGK", "dec", 4, "ABCDEFGHIJKL", 12, &["KEY2", "DHLBFJAEICGK"][..]),
    ] {
        let noun = if count == 1 { "char" } else { "chars" };
        let prefix = format!("Columnar · {mode} · cols={cols} · {count} {noun}");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong columnar output for '{q}'");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Single-char identity cases: output preserves the character verbatim, so check subtitle-only non-echo.
    for (q, mode, forbidden) in [
        ("columnar K9 X", "enc", &["K9"][..]),
        ("columnar dec K9 X", "dec", &["K9"][..]),
    ] {
        let prefix = format!("Columnar · {mode} · cols=2 · 1 char");
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, "X");
            assert_subtitle_prefix(q, &eval, &prefix);
            assert_subtitle_no_echo(q, &eval, forbidden);
        }
    }
    let max_key_q = format!("columnar {} X", "Z".repeat(MAX_V39_KEY_CHARS));
    let max_key_eval = assert_calc_top(&model, &max_key_q);
    assert_eq!(max_key_eval.primary_output, "X");
    assert_subtitle_prefix(&max_key_q, &max_key_eval, "Columnar · enc · cols=64 · 1 char");
    let max_text_q = format!("columnar BA {}", "A".repeat(MAX_V39_TEXT_CHARS));
    let max_text_eval = assert_calc_top(&model, &max_text_q);
    assert_eq!(max_text_eval.primary_output, "A".repeat(MAX_V39_TEXT_CHARS));
    assert_subtitle_prefix(&max_text_q, &max_text_eval, "Columnar · enc · cols=2 · 512 chars");
}

#[test]
fn omniray_v39_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("adfgvx", "adfgvx", "square"),
        mk_test_desktop_app("nihilist", "nihilist", "polybius"),
        mk_test_desktop_app("columnar", "columnar", "transpose"),
    ]);
    for bare in [
        "adfgvx", "adfgvx   ", "ADFGVX",
        "nihilist", "nihilist   ", "NIHILIST",
        "columnar", "columnar   ", "COLUMNAR",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }
    for palette_q in ["adfgvx", "nihilist", "columnar"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("adfgvx PRIVACY:CARGO attackat1200am", "VAFVFFAGFGVVGAVVFGXGVAGVAGVV"),
        ("nihilist ZEBRAS:RUSSIAN DYNAMITEWINTERPALACE", "37 106 62 36 67 47 86 26 104 53 62 77 27 55 57 66 55 36 54 27"),
        ("columnar ZEBRAS WEAREDISCOVEREDFLEEATONCE", "EVLNACDTESEAROFODEECWIREE"),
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
fn omniray_v39_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "adfgvx\u{3000}", "nihilist\u{00A0}", "columnar\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v39_rejects_malformed_bidi_control_nbsp_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_v39 = "A".repeat(OVERSIZED_V39_CHARS);
    let big_key = "A".repeat(OVERSIZED_V39_KEY_CHARS);
    let big_tkey = "A".repeat(OVERSIZED_ADFGVX_TKEY_CHARS);
    let big_max = "A".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("adfgvx {big_key}:AB HELLO"), format!("adfgvx AB:{big_tkey} HELLO"),
        format!("adfgvx AB:CD {big_v39}"), format!("adfgvx AB:CD {big_max}"),
        format!("nihilist {big_key}:AB HELLO"), format!("nihilist AB:{big_key} HELLO"),
        format!("nihilist AB:CD {big_v39}"), format!("nihilist AB:CD {big_max}"),
        format!("columnar {big_key} HELLO"), format!("columnar AB {big_v39}"),
        format!("columnar AB {big_max}"),
    ];
    for bad_q in [
        // adfgvx
        "adfgvx", "adfgvx   ", "adfgvx SECRET:KEY", "adfgvx enc SECRET:KEY", "adfgvx dec SECRET:KEY",
        "adfgvx SECRET HELLO", "adfgvx :KEY HELLO", "adfgvx SQ: HELLO", "adfgvx A:BC:D HELLO",
        "adfgvx SQ:K HELLO", "adfgvx SQ:K1 HELLO", "adfgvx SQ:K! HELLO", "adfgvx SQ!:KEY HELLO",
        "adfgvx café:KEY HELLO", "adfgvx SQ:KEY !!!", "adfgvx SQ:KEY 你好",
        "adfgvx dec SQ:KEY A", "adfgvx dec SQ:KEY ADF", "adfgvx dec SQ:KEY AD FG",
        "adfgvx dec SQ:KEY AB", "adfgvx dec SQ:KEY AD12", "adfgvx dec SQ:KEY ADÉF",
        "adfgvx SQ:KEY HI\u{00A0}GO", "adfgvx S\u{00A0}Q:KEY HI", "adfgvx S\u{202E}Q:KEY HI",
        "adfgvx SQ:KEY H\u{200B}I", "adfgvx \u{FEFF}SQ:KEY HI", "adfgvx \u{061C}enc SQ:KEY HI",
        "adfgvx SQ:KEY HI\x1b", "adfgvx SQ:KEY HI\x07", "adfgvx SQ:KEY HI\u{0000}",
        "adfgvx \u{009B}SQ:KEY HI", "adfgvx SQ:KEY HI\tGO", "adfgvx SQ:KEY HI\nGO",
        // nihilist
        "nihilist", "nihilist   ", "nihilist SQ:NK", "nihilist enc SQ:NK", "nihilist dec SQ:NK",
        "nihilist SECRET HELLO", "nihilist :NK HELLO", "nihilist SQ: HELLO", "nihilist A:B:C HELLO",
        "nihilist SQ1:NK HELLO", "nihilist SQ:NK1 HELLO", "nihilist SQ!:NK HELLO", "nihilist café:NK HELLO",
        "nihilist SQ:NK 12345", "nihilist SQ:NK !!!", "nihilist SQ:NK 你好",
        "nihilist dec SQ:NK +55", "nihilist dec SQ:NK -55", "nihilist dec SQ:NK abc",
        "nihilist dec A:A 21", "nihilist dec A:A 22 27", "nihilist dec A:A 72", "nihilist dec A:A 0",
        "nihilist SQ:NK HI\u{00A0}GO", "nihilist S\u{00A0}Q:NK HI", "nihilist S\u{202E}Q:NK HI",
        "nihilist SQ:NK H\u{200B}I", "nihilist \u{FEFF}SQ:NK HI", "nihilist \u{061C}enc SQ:NK HI",
        "nihilist SQ:NK HI\x1b", "nihilist SQ:NK HI\x07", "nihilist SQ:NK HI\u{0000}",
        "nihilist \u{009B}SQ:NK HI", "nihilist SQ:NK HI\tGO", "nihilist SQ:NK HI\nGO",
        // columnar
        "columnar", "columnar   ", "columnar KEY", "columnar enc KEY", "columnar dec KEY",
        "columnar K HELLO", "columnar K! HELLO", "columnar café HELLO", "columnar K-1 HELLO",
        "columnar KEY HI\u{00A0}GO", "columnar K\u{00A0}EY HI", "columnar K\u{202E}EY HI",
        "columnar KEY H\u{200B}I", "columnar \u{FEFF}KEY HI", "columnar \u{061C}enc KEY HI",
        "columnar KEY HI\x1b", "columnar KEY HI\x07", "columnar KEY HI\u{0000}",
        "columnar \u{009B}KEY HI", "columnar KEY HI\tGO", "columnar KEY HI\nGO",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v39 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v39 query must not emit Calc");
    }
}

#[test]
fn omniray_v39_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "adfgvx PRIVACY:CARGO attackat1200am",
        "adfgvx dec PRIVACY:CARGO VAFVFFAGFGVVGAVVFGXGVAGVAGVV",
        "adfgvx 0123456789:ABCDE Z",
        "nihilist ZEBRAS:RUSSIAN DYNAMITEWINTERPALACE",
        "nihilist dec SECRET:CODE 44 54 57 46 55 94 65 26 47 65",
        "nihilist ALPHA:Z J",
        "columnar ZEBRAS WEAREDISCOVEREDFLEEATONCE",
        "columnar dec TOMATO lrloeW,dH !ol",
        "columnar K9 X",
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
