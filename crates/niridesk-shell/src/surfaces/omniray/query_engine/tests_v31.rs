//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v31 offline utilities (`crc24`, `b45`, `b32c`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo, non-ASCII whitespace non-panic
//! behavior, malformed/Bidi/control/oversized rejection, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `rfc_codec_tools` caps: CRC-24 (512 B), Base45 (512 B / 768), Crockford-B32 (512 B / 820).
const OVERSIZED_CRC24_BYTES: usize = 513;
const OVERSIZED_B45_BYTES: usize = 513;
const OVERSIZED_B45_ENC_LEN: usize = 769;
const OVERSIZED_B32C_BYTES: usize = 513;
const OVERSIZED_B32C_ENC_LEN: usize = 821;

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
    assert!(eval.color.is_none(), "offline v31 tool '{query}' must not emit a color swatch");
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
fn omniray_v31_crc24_matches_rfc4880_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("crc24 123456789", "0x21CF02", "CRC-24/OpenPGP · 9 B · utf8", &["123456789"][..]),
        ("CRC24 0x313233343536373839", "0x21CF02", "CRC-24/OpenPGP · 9 B · hex", &["313233", "0x313233343536373839"][..]),
        ("crc24 0X00", "0x6169D3", "CRC-24/OpenPGP · 1 B · hex", &["0X00", "0x00"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong crc24 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong crc24 subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "crc24 secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v31_b45_encodes_decodes_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("b45 enc AB", "BB8", "Base45 · enc · 2 B -> 3 chars · utf8", &["AB"][..]),
        ("b45 enc Hello!!", "%69 VD92EX0", "Base45 · enc · 7 B -> 11 chars · utf8", &["Hello"][..]),
        ("b45 enc base-45", "UJCLQE7W581", "Base45 · enc · 7 B -> 11 chars · utf8", &["base-45"][..]),
        ("b45 enc ietf!", "QED8WEX0", "Base45 · enc · 5 B -> 8 chars · utf8", &["ietf"][..]),
        ("B45 ENC 0x0024", " 00", "Base45 · enc · 2 B -> 3 chars · hex", &["0024"][..]),
        ("b45 dec %69 VD92EX0", "0x48656C6C6F2121", "Base45 · dec · 11 chars -> 7 B · utf8", &["Hello", "VD92EX0"][..]),
        ("b45 dec  00", "0x0024", "Base45 · dec · 3 chars -> 2 B · bin", &[" 00"][..]),
        ("b45 dec QED8WEX0", "0x6965746621", "Base45 · dec · 8 chars -> 5 B · utf8", &["ietf", "QED8WEX0"][..]),
        ("b45 dec U5", "0xFF", "Base45 · dec · 2 chars -> 1 B · bin", &["U5"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b45 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b45 subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "b45 enc secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v31_b32c_encodes_decodes_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        // `"Crockford"` legitimately contains `"f"`/`"fo"`, so keep those short probes out of `forbidden`.
        ("b32c enc f", "CR", "Crockford-B32 · enc · 1 B -> 2 chars · utf8", &[][..]),
        ("b32c enc fo", "CSQG", "Crockford-B32 · enc · 2 B -> 4 chars · utf8", &[][..]),
        ("b32c enc foo", "CSQPY", "Crockford-B32 · enc · 3 B -> 5 chars · utf8", &["foo"][..]),
        ("b32c enc foobar", "CSQPYRK1E8", "Crockford-B32 · enc · 6 B -> 10 chars · utf8", &["foobar"][..]),
        ("B32C ENC 0x666F6F626172", "CSQPYRK1E8", "Crockford-B32 · enc · 6 B -> 10 chars · hex", &["666F6F"][..]),
        ("b32c enc Hello", "91JPRV3F", "Crockford-B32 · enc · 5 B -> 8 chars · utf8", &["Hello"][..]),
        ("b32c dec csqp-yrkl-e8", "0x666F6F626172", "Crockford-B32 · dec · 10 chars -> 6 B · utf8", &["foobar", "csqp-yrkl-e8"][..]),
        ("b32c dec oO-iI-lL-00", "0x0002108400", "Crockford-B32 · dec · 8 chars -> 5 B · bin", &["oO-iI-lL-00", "oO-iI"][..]),
        ("b32c dec ZW", "0xFF", "Crockford-B32 · dec · 2 chars -> 1 B · bin", &["ZW"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b32c output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b32c subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "b32c enc secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v31_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("crc24", "crc24", "openpgp"),
        mk_test_desktop_app("b45", "b45", "base45"),
        mk_test_desktop_app("b32c", "b32c", "crockford"),
    ]);
    for bare in ["crc24", "crc24   ", "CRC24", "b45", "b45   ", "B45", "b32c", "b32c   ", "B32C"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["crc24", "b45", "b32c"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("crc24 123456789", "0x21CF02"),
        ("b45 enc Hello!!", "%69 VD92EX0"),
        ("b32c enc foobar", "CSQPYRK1E8"),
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
fn omniray_v31_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("crc24\u{3000}123456789", "0x21CF02"),
        ("crc24\u{00A0}0x00", "0x6169D3"),
        ("b45\u{3000}dec\u{00A0}%69 VD92EX0", "0x48656C6C6F2121"),
        ("b45\u{00A0}enc\u{3000}AB", "BB8"),
        ("b32c\u{00A0}enc\u{3000}foobar", "CSQPYRK1E8"),
        ("b32c\u{3000}dec\u{00A0}csqp-yrkl-e8", "0x666F6F626172"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "crc24\u{3000}", "b45\u{00A0}", "b32c\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v31_rejects_malformed_overflow_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_crc_txt = "a".repeat(OVERSIZED_CRC24_BYTES);
    let big_crc_hex = "aa".repeat(OVERSIZED_CRC24_BYTES);
    let big_b45_txt = "a".repeat(OVERSIZED_B45_BYTES);
    let big_b45_hex = "41".repeat(OVERSIZED_B45_BYTES);
    let big_b45_enc = "0".repeat(OVERSIZED_B45_ENC_LEN);
    let big_b32_txt = "a".repeat(OVERSIZED_B32C_BYTES);
    let big_b32_hex = "66".repeat(OVERSIZED_B32C_BYTES);
    let big_b32_enc = "0".repeat(OVERSIZED_B32C_ENC_LEN);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("crc24 {big_crc_txt}"), format!("crc24 0x{big_crc_hex}"), format!("crc24 {big_max}"),
        format!("b45 enc {big_b45_txt}"), format!("b45 enc 0x{big_b45_hex}"),
        format!("b45 dec {big_b45_enc}"), format!("b45 enc {big_max}"),
        format!("b32c enc {big_b32_txt}"), format!("b32c enc 0x{big_b32_hex}"),
        format!("b32c dec {big_b32_enc}"), format!("b32c enc {big_max}"),
    ];
    for bad_q in [
        "crc24", "crc24   ", "crc24 0x", "crc24 0X", "crc24 0x1", "crc24 0xGG", "crc24 0x12 34",
        "crc24 a\u{202E}b", "crc24 a\u{200B}b", "crc24 a\x1bb", "crc24 \u{FEFF}a",
        "crc24 \u{061C}a", "crc24 a\x07", "crc24 a\u{0000}", "crc24 \u{009B}123",
        "b45", "b45   ", "b45 enc", "b45 enc   ", "b45 enc 0x", "b45 enc 0x1", "b45 enc 0xGG",
        "b45 dec", "b45 dec   ", "b45 dec 0", "b45 dec 0000", "b45 dec GGW", "b45 dec bb8",
        // Note: `build_omni_items` trims outer query whitespace, so test interior invalid space
        // length (`"0 00"`, `len % 3 == 1`) and preserved post-delimiter leading space (`" 000"`).
        "b45 dec V5", "b45 dec 0 00", "b45 dec  000", "b45 raw AB",
        "b45 enc A\u{202E}B", "b45 enc A\u{200B}B", "b45 enc A\x1bB", "b45 enc \u{FEFF}AB",
        "b45 enc \u{061C}AB", "b45 enc AB\x07", "b45 enc AB\u{0000}", "b45 dec \u{009B}BB8",
        "b32c", "b32c   ", "b32c enc", "b32c enc   ", "b32c enc 0x", "b32c enc 0x1", "b32c enc 0xZZ",
        "b32c dec", "b32c dec   ", "b32c dec ---", "b32c dec 0U", "b32c dec 0=",
        "b32c dec 0", "b32c dec 000", "b32c dec 000000", "b32c dec CS", "b32c dec ZX",
        "b32c dec 00 00", "b32c raw foo",
        "b32c enc fo\u{202E}o", "b32c enc fo\u{200B}o", "b32c enc fo\x1bo", "b32c enc \u{FEFF}foo",
        "b32c enc \u{061C}foo", "b32c enc foo\x07", "b32c enc foo\u{0000}", "b32c dec \u{009B}CSQPY",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v31 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v31 query must not emit Calc");
    }
}

#[test]
fn omniray_v31_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "crc24 123456789", "CRC24 0x313233343536373839", "crc24 0X00",
        "b45 enc AB", "b45 enc Hello!!", "b45 enc base-45", "b45 enc ietf!",
        "B45 ENC 0x0024", "b45 dec %69 VD92EX0", "b45 dec  00", "b45 dec QED8WEX0", "b45 dec U5",
        "b32c enc f", "b32c enc fo", "b32c enc foo", "b32c enc foobar",
        "B32C ENC 0x666F6F626172", "b32c enc Hello",
        "b32c dec csqp-yrkl-e8", "b32c dec oO-iI-lL-00", "b32c dec ZW",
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
