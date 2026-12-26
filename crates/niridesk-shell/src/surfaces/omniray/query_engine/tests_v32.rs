//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v32 offline utilities (`bech32`, `b58c`, `nato`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo, non-ASCII whitespace non-panic
//! behavior, malformed/Bidi/control/oversized rejection, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `addr_phonetic_tools` caps: Bech32 (90), Base58Check (256 B / 360 chars), NATO (32).
const OVERSIZED_BECH32_DATA_LEN: usize = 89; // "a1" + 89 'q's = 91 chars (> 90)
const OVERSIZED_B58C_BYTES: usize = 257;
const OVERSIZED_B58C_ENC_LEN: usize = 361;
const OVERSIZED_NATO_CHARS: usize = 33;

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
    assert!(eval.color.is_none(), "offline v32 tool '{query}' must not emit a color swatch");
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
fn omniray_v32_bech32_matches_bip173_and_bip350_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("bech32 A12UEL5L", "valid (Bech32)", "Bech32 · hrp=1B · 6 chars", &["2UEL5L", "A12UEL5L"][..]),
        ("bech32 a12uel5l", "valid (Bech32)", "Bech32 · hrp=1B · 6 chars", &["2uel5l", "a12uel5l"][..]),
        ("bech32 an83characterlonghumanreadablepartthatcontainsthenumber1andtheexcludedcharactersbio1tt5tgs",
            "valid (Bech32)", "Bech32 · hrp=83B · 6 chars", &["an83character", "tt5tgs"][..]),
        ("bech32 abcdef1qpzry9x8gf2tvdw0s3jn54khce6mua7lmqqqxw",
            "valid (Bech32)", "Bech32 · hrp=6B · 38 chars", &["abcdef", "mqqqxw"][..]),
        ("bech32 11qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqc8247j",
            "valid (Bech32)", "Bech32 · hrp=1B · 88 chars", &["qqqqqq", "c8247j"][..]),
        ("bech32 split1checkupstagehandshakeupstreamerranterredcaperred2y9e3w",
            "valid (Bech32)", "Bech32 · hrp=5B · 54 chars", &["split", "2y9e3w"][..]),
        ("bech32 ?1ezyfcl", "valid (Bech32)", "Bech32 · hrp=1B · 6 chars", &["ezyfcl"][..]),
        ("bech32 A1LQFN3A", "valid (Bech32m)", "Bech32 · hrp=1B · 6 chars", &["LQFN3A"][..]),
        ("BECH32 abcdef1l7aum6echk45nj3s0wdvt2fg8x9yrzpqzd3ryx",
            "valid (Bech32m)", "Bech32 · hrp=6B · 38 chars", &["abcdef", "l7aum6"][..]),
        ("bech32 split1checkupstagehandshakeupstreamerranterredcaperredlc445v",
            "valid (Bech32m)", "Bech32 · hrp=5B · 54 chars", &["split", "lc445v"][..]),
        ("bech32 A12UEL5M", "invalid checksum", "Bech32 · hrp=1B · 6 chars", &["UEL5M"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong bech32 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong bech32 subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
}

#[test]
fn omniray_v32_b58c_encodes_decodes_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("b58c enc 0x00010966776006953D5567439E5E39F86A0D273BEE",
            "16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM", "Base58Check · enc · 21 B -> 33 chars", &["010966", "3BEE"][..]),
        ("B58C DEC 16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM",
            "0x00010966776006953D5567439E5E39F86A0D273BEE", "Base58Check · dec · 33 chars -> 21 B", &["16Uw", "MtjvM"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b58c output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b58c subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    // Leading zero bytes are preserved as leading '1's and round-trip cleanly.
    let zeros_enc = assert_calc_top(&model, "b58c enc 0x0000");
    assert!(zeros_enc.primary_output.starts_with("11"), "missing leading '11': {zeros_enc:?}");
    assert!(zeros_enc.subtitle.starts_with("Base58Check · enc · 2 B -> "));
    let zeros_dec = assert_eq_mode_calc_top(&model, &format!("b58c dec {}", zeros_enc.primary_output));
    assert_eq!(zeros_dec.primary_output, "0x0000");
    assert_eq!(zeros_dec.subtitle, format!("Base58Check · dec · {} chars -> 2 B", zeros_enc.primary_output.len()));

    let secret_q = "b58c enc 0xDEADBEEFCAFEBABE";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["DEADBEEF", "CAFEBABE", "deadbeef"]);
    }
}

#[test]
fn omniray_v32_nato_maps_alphabet_digits_punct_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("nato abcdefghijklm", "Alpha Bravo Charlie Delta Echo Foxtrot Golf Hotel India Juliet Kilo Lima Mike",
            "NATO · 13 chars -> 13 words", &["abcdefghijklm", "abcde"][..]),
        ("NATO NOPQRSTUVWXYZ", "November Oscar Papa Quebec Romeo Sierra Tango Uniform Victor Whiskey X-ray Yankee Zulu",
            "NATO · 13 chars -> 13 words", &["NOPQRSTUVWXYZ", "NOPQ"][..]),
        ("nato 0123456789-.", "Zero One Two Three Four Five Six Seven Eight Nine Dash Dot",
            "NATO · 12 chars -> 12 words", &["0123456789"][..]),
        ("nato a b-1.z", "Alpha Bravo Dash One Dot Zulu", "NATO · 7 chars -> 6 words", &["b-1.z"][..]),
        ("nato sos", "Sierra Oscar Sierra", "NATO · 3 chars -> 3 words", &["sos"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong nato output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong nato subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "nato secret99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret99", "secret"]);
    }
}

#[test]
fn omniray_v32_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("bech32", "bech32", "bip173"),
        mk_test_desktop_app("b58c", "b58c", "base58check"),
        mk_test_desktop_app("nato", "nato", "phonetic"),
    ]);
    for bare in ["bech32", "bech32   ", "BECH32", "b58c", "b58c   ", "B58C", "nato", "nato   ", "NATO"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["bech32", "b58c", "nato"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("bech32 A12UEL5L", "valid (Bech32)"),
        ("b58c enc 0x00010966776006953D5567439E5E39F86A0D273BEE", "16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM"),
        ("nato sos", "Sierra Oscar Sierra"),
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
fn omniray_v32_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("bech32\u{3000}A12UEL5L", "valid (Bech32)"),
        ("bech32\u{00A0}A1LQFN3A", "valid (Bech32m)"),
        ("b58c\u{3000}enc\u{00A0}0x00010966776006953D5567439E5E39F86A0D273BEE", "16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM"),
        ("b58c\u{00A0}dec\u{3000}16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM", "0x00010966776006953D5567439E5E39F86A0D273BEE"),
        ("nato\u{00A0}sos", "Sierra Oscar Sierra"),
        ("nato\u{3000}a b-1.z", "Alpha Bravo Dash One Dot Zulu"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "bech32\u{3000}", "b58c\u{00A0}", "nato\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v32_rejects_malformed_overflow_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_bech32 = format!("a1{}", "q".repeat(OVERSIZED_BECH32_DATA_LEN));
    let big_b58c_hex = "aa".repeat(OVERSIZED_B58C_BYTES);
    let big_b58c_enc = "1".repeat(OVERSIZED_B58C_ENC_LEN);
    let big_nato = "a".repeat(OVERSIZED_NATO_CHARS);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("bech32 {big_bech32}"), format!("bech32 {big_max}"),
        format!("b58c enc 0x{big_b58c_hex}"), format!("b58c dec {big_b58c_enc}"), format!("b58c enc {big_max}"),
        format!("nato {big_nato}"), format!("nato {big_max}"),
    ];
    for bad_q in [
        "bech32", "bech32   ", "bech32 A12UEL5l", "bech32 pzry9x0s0muk", "bech32 1pzry9x0s0muk",
        "bech32 x1b4n0q5v", "bech32 li1dgmt3", "bech32 de1lg7wt\u{00FF}", "bech32 bc1b00000",
        "bech32 bc1i00000", "bech32 bc1o00000", "bech32 A12U\u{202E}EL5L", "bech32 A12U\u{200B}EL5L",
        "bech32 A12U\x1bEL5L", "bech32 \u{FEFF}A12UEL5L", "bech32 \u{061C}A12UEL5L", "bech32 A12UEL5L\x07",
        "bech32 A12UEL5L\u{0000}", "bech32 \u{009B}A12UEL5L",
        "b58c", "b58c   ", "b58c enc", "b58c enc   ", "b58c enc 0x", "b58c enc 0x1", "b58c enc 0xGG",
        "b58c enc hello", "b58c dec", "b58c dec   ", "b58c dec 0OIl", "b58c dec 1111", "b58c dec 11111",
        "b58c dec 16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvN", "b58c dec a b", "b58c raw 0x00",
        "b58c enc 0x00\u{202E}01", "b58c enc 0x00\u{200B}01", "b58c enc 0x00\x1b01", "b58c enc \u{FEFF}0x00",
        "b58c enc \u{061C}0x00", "b58c dec 16Uw\x07LL9", "b58c dec 16Uw\u{0000}LL9", "b58c dec \u{009B}16Uw",
        "nato", "nato   ", "nato a_b", "nato a/b", "nato café", "nato hi!", "nato a\u{00A0}b",
        "nato a\u{202E}b", "nato a\u{200B}b", "nato a\x1bb", "nato \u{FEFF}a", "nato \u{061C}a",
        "nato a\x07", "nato a\u{0000}", "nato \u{009B}sos",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v32 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v32 query must not emit Calc");
    }
}

#[test]
fn omniray_v32_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "bech32 A12UEL5L", "bech32 a12uel5l",
        "bech32 abcdef1qpzry9x8gf2tvdw0s3jn54khce6mua7lmqqqxw",
        "bech32 A1LQFN3A", "BECH32 abcdef1l7aum6echk45nj3s0wdvt2fg8x9yrzpqzd3ryx",
        "bech32 A12UEL5M",
        "b58c enc 0x00010966776006953D5567439E5E39F86A0D273BEE",
        "B58C DEC 16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM",
        "b58c enc 0x0000",
        "nato abcdefghijklm", "NATO NOPQRSTUVWXYZ", "nato 0123456789-.", "nato a b-1.z", "nato sos",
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
