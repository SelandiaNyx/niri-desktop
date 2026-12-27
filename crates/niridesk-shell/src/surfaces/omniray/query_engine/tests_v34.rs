//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v34 offline utilities (`atbash`, `vigenere`, `bacon`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input/key echo, non-ASCII whitespace
//! non-panic behavior, malformed/Bidi/control/oversized rejection, and
//! `validate_single_language_copy` purity.
//!
//! ## Integration Alignment Notes (for merge with `ah09` backend)
//! - Subtitle format assumptions (ASCII-safe `·` separator, zero raw-input/key echo, matching
//!   `cipher_phonetic_tools.rs` conventions):
//!   - `atbash`: prefix `"Atbash"`, singular `"1 letter"` vs plural `"{n} letters"`.
//!   - `vigenere`: prefix `"Vigenere"`, contains `"enc"`/`"dec"`, singular/plural count.
//!   - `bacon`: prefix `"Bacon"`, contains `"enc"`/`"dec"`, singular/plural count.
//!
//! `assert_subtitle_meta` asserts these invariants without over-constraining minor unit wording
//! (`letter`/`letters` vs `char`/`chars` vs `code`/`codes`) so integration aligns cleanly.
//! - Standard 26-letter 5-bit binary Baconian vector note:
//!   `A=0=AAAAA`, `J=9=ABAAB`, `S=18=BAABA`, `Z=25=BBAAB` (5-bit MSB-first, `0->A`, `1->B`).
//!   NOTE: the Wave 48 brief wrote `Z=BAABA` (index 18, which is `S` in 5-bit binary). Verify
//!   `ah09`'s `Z` entry matches `BBAAB` (25) on integration.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches v34 spec caps: Atbash (128), Vigenere key (32) / text (128), Bacon (32).
const OVERSIZED_ATBASH_CHARS: usize = 129;
const OVERSIZED_VIGENERE_KEY_CHARS: usize = 33;
const OVERSIZED_VIGENERE_TEXT_CHARS: usize = 129;
const OVERSIZED_BACON_CHARS: usize = 33;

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
    assert!(eval.color.is_none(), "offline v34 tool '{query}' must not emit a color swatch");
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

fn assert_subtitle_meta(query: &str, eval: &OmniEvalResult, tool: &str, mode: Option<&str>, count: usize) {
    let sub = &eval.subtitle;
    assert!(sub.starts_with(tool), "subtitle '{sub}' must start with '{tool}' for '{query}'");
    assert!(sub.contains('·'), "subtitle '{sub}' must use '·' separator for '{query}'");
    if let Some(m) = mode {
        assert!(sub.contains(m), "subtitle '{sub}' missing mode '{m}' for '{query}'");
    }
    let count_tok = format!(" {count} ");
    assert!(sub.contains(&count_tok), "subtitle '{sub}' missing count '{count}' for '{query}'");
    if count == 1 {
        for plural in ["1 letters", "1 chars", "1 codes", "1 groups", "1 chunks"] {
            assert!(!sub.contains(plural), "subtitle '{sub}' used plural '{plural}' for '{query}'");
        }
    } else {
        for singular in [
            format!("{count} letter"),
            format!("{count} char"),
            format!("{count} code"),
            format!("{count} group"),
            format!("{count} chunk"),
        ] {
            let plural = format!("{singular}s");
            if sub.contains(&singular) {
                assert!(sub.contains(&plural), "subtitle '{sub}' used singular '{singular}' for '{query}'");
            }
        }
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
fn omniray_v34_atbash_mirror_cipher_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, count, forbidden) in [
        ("atbash Hello World", "Svool Dliow", 10, &["Hello", "World"][..]),
        ("atbash Svool Dliow", "Hello World", 10, &["Svool", "Dliow"][..]),
        ("ATBASH abcXYZ", "zyxCBA", 6, &["abc", "XYZ"][..]),
        ("atbash a", "z", 1, &["atbash"][..]),
        ("atbash Z", "A", 1, &["atbash"][..]),
        ("atbash  Hello World  ", "Svool Dliow", 10, &["Hello", "World"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong atbash output for '{q}'");
            assert_subtitle_meta(q, &eval, "Atbash", None, count);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "atbash SecretPhrase";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["SecretPhrase", "Secret", "Phrase"]);
    }
}

#[test]
fn omniray_v34_vigenere_enc_dec_preserves_case_and_spaces_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, count, forbidden) in [
        ("vigenere enc KEY Hello", "enc", "Rijvs", 5, &["KEY", "Hello"][..]),
        ("vigenere dec KEY Rijvs", "dec", "Hello", 5, &["KEY", "Rijvs"][..]),
        ("vigenere enc key Hello", "enc", "Rijvs", 5, &["Hello"][..]),
        ("VIGENERE ENC KeY Hello", "enc", "Rijvs", 5, &["KeY", "Hello"][..]),
        ("vigenere enc KEY Hi There", "enc", "Rm Rripo", 7, &["KEY", "There"][..]),
        ("vigenere dec KEY Rm Rripo", "dec", "Hi There", 7, &["KEY", "Rripo"][..]),
        ("vigenere enc a Hello", "enc", "Hello", 5, &["vigenere"][..]),
        ("vigenere enc KEY H", "enc", "R", 1, &["KEY"][..]),
        ("vigenere dec KEY R", "dec", "H", 1, &["KEY"][..]),
        ("vigenere enc B zZ", "enc", "aA", 2, &["vigenere"][..]),
        ("vigenere dec B aA", "dec", "zZ", 2, &["vigenere"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong vigenere output for '{q}'");
            assert_subtitle_meta(q, &eval, "Vigenere", Some(mode), count);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "vigenere enc SecretKey TopSecret";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["SecretKey", "TopSecret", "Secret"]);
    }
}

#[test]
fn omniray_v34_bacon_enc_dec_standard_26_letter_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, mode, want_out, count, forbidden) in [
        ("bacon enc HELLO", "enc", "AABBB AABAA ABABB ABABB ABBBA", 5, &["HELLO", "hello"][..]),
        ("bacon enc hello", "enc", "AABBB AABAA ABABB ABABB ABBBA", 5, &["hello"][..]),
        ("BACON ENC A", "enc", "AAAAA", 1, &["BACON"][..]),
        ("bacon enc J", "enc", "ABAAB", 1, &["bacon"][..]),
        ("bacon enc S", "enc", "BAABA", 1, &["bacon"][..]),
        // 5-bit binary 25 = 11001 = BBAAB (see alignment note in module header).
        ("bacon enc Z", "enc", "BBAAB", 1, &["bacon"][..]),
        ("bacon enc AB", "enc", "AAAAA AAAAB", 2, &["bacon"][..]),
        ("bacon dec AABBB AABAA ABABB ABABB ABBBA", "dec", "HELLO", 5, &["AABBB", "ABABB"][..]),
        ("bacon dec aabbbaabaaababbababbabbba", "dec", "HELLO", 5, &["aabbb", "abbba"][..]),
        ("bacon dec aabbb AABAA", "dec", "HE", 2, &["aabbb", "AABAA"][..]),
        ("bacon dec AAAAA", "dec", "A", 1, &["AAAAA"][..]),
        ("bacon dec ABAAB", "dec", "J", 1, &["ABAAB"][..]),
        ("bacon dec BAABA", "dec", "S", 1, &["BAABA"][..]),
        ("bacon dec BBAAB", "dec", "Z", 1, &["BBAAB"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong bacon output for '{q}'");
            assert_subtitle_meta(q, &eval, "Bacon", Some(mode), count);
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "bacon enc SECRET";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["SECRET", "secret"]);
    }
}

#[test]
fn omniray_v34_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("atbash", "atbash", "mirror"),
        mk_test_desktop_app("vigenere", "vigenere", "cipher"),
        mk_test_desktop_app("bacon", "bacon", "baconian"),
    ]);
    for bare in [
        "atbash", "atbash   ", "ATBASH",
        "vigenere", "vigenere   ", "VIGENERE",
        "bacon", "bacon   ", "BACON",
    ] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["atbash", "vigenere", "bacon"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("atbash Hello World", "Svool Dliow"),
        ("vigenere enc KEY Hello", "Rijvs"),
        ("bacon enc HELLO", "AABBB AABAA ABABB ABABB ABBBA"),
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
fn omniray_v34_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("atbash\u{3000}Hello World", "Svool Dliow"),
        ("atbash\u{00A0}abcXYZ", "zyxCBA"),
        ("vigenere\u{3000}enc\u{00A0}KEY\u{3000}Hello", "Rijvs"),
        ("vigenere\u{00A0}dec\u{3000}KEY\u{00A0}Rijvs", "Hello"),
        ("bacon\u{3000}enc\u{00A0}HELLO", "AABBB AABAA ABABB ABABB ABBBA"),
        ("bacon\u{00A0}dec\u{3000}AABBB AABAA", "HE"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "atbash\u{3000}", "vigenere\u{00A0}", "bacon\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v34_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_atbash = "a".repeat(OVERSIZED_ATBASH_CHARS);
    let big_vig_key = "K".repeat(OVERSIZED_VIGENERE_KEY_CHARS);
    let big_vig_text = "a".repeat(OVERSIZED_VIGENERE_TEXT_CHARS);
    let big_bacon_enc = "A".repeat(OVERSIZED_BACON_CHARS);
    let big_bacon_dec = "AAAAA".repeat(OVERSIZED_BACON_CHARS);
    let big_max = "a".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("atbash {big_atbash}"), format!("atbash {big_max}"),
        format!("vigenere enc {big_vig_key} Hello"), format!("vigenere enc KEY {big_vig_text}"),
        format!("vigenere enc KEY {big_max}"),
        format!("bacon enc {big_bacon_enc}"), format!("bacon dec {big_bacon_dec}"),
        format!("bacon enc {big_max}"),
    ];
    for bad_q in [
        "atbash", "atbash   ", "atbash café", "atbash Hello\u{00A0}World",
        "atbash He\u{202E}llo", "atbash He\u{200B}llo", "atbash \u{FEFF}Hello",
        "atbash \u{061C}Hello", "atbash Hello\x1b", "atbash Hello\x07",
        "atbash Hello\u{0000}", "atbash \u{009B}Hello",
        "vigenere", "vigenere   ", "vigenere enc", "vigenere enc KEY", "vigenere enc KEY   ",
        "vigenere enc 123 Hello", "vigenere enc K1Y Hello", "vigenere enc K-Y Hello",
        "vigenere enc KEY café", "vigenere rot KEY Hello",
        "vigenere enc K\u{202E}EY Hello", "vigenere enc KEY He\u{200B}llo",
        "vigenere \u{FEFF}enc KEY Hello", "vigenere \u{061C}dec KEY Rijvs",
        "vigenere enc KEY Hello\x1b", "vigenere dec KEY Rijvs\x07",
        "vigenere dec KEY Rijvs\u{0000}", "vigenere \u{009B}enc KEY Hello",
        "bacon", "bacon   ", "bacon enc", "bacon enc   ", "bacon enc hi1",
        "bacon enc hi!", "bacon enc café", "bacon enc a\u{00A0}b",
        "bacon dec", "bacon dec   ", "bacon dec AAAA", "bacon dec AAAAA B",
        "bacon dec AAACA", "bacon dec BBABA", "bacon dec BBBBB", "bacon dec AABBB\u{00A0}AABAA",
        "bacon rot HELLO", "bacon enc HE\u{202E}LLO", "bacon enc HE\u{200B}LLO",
        "bacon \u{FEFF}enc HELLO", "bacon \u{061C}dec AAAAA",
        "bacon dec AAAAA\x1b", "bacon dec AAAAA\x07", "bacon dec AAAAA\u{0000}",
        "bacon \u{009B}dec AAAAA",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v34 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v34 query must not emit Calc");
    }
}

#[test]
fn omniray_v34_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "atbash Hello World", "ATBASH abcXYZ", "atbash a",
        "vigenere enc KEY Hello", "vigenere dec KEY Rijvs", "vigenere enc KEY Hi There",
        "bacon enc HELLO", "BACON ENC A", "bacon enc Z",
        "bacon dec AABBB AABAA ABABB ABABB ABBBA", "bacon dec aabbbaabaaababbababbbabba",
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
