//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v28 offline utilities (`crc32c`, `b62`, `z85`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo on `crc32c` and `z85 dec`,
//! non-ASCII whitespace non-panic behavior, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `fs_codec_tools` payload caps: CRC-32C / Z85 enc (1024 B), Base62 (128 B), Z85 dec (1280 chars).
const OVERSIZED_CRC_Z85_BYTES: usize = 1025;
const OVERSIZED_B62_BYTES: usize = 129;
const OVERSIZED_Z85_DEC_CHARS: usize = 1285;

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
    assert!(eval.color.is_none(), "offline v28 tool '{query}' must not emit a color swatch");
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
fn omniray_v28_crc32c_computes_rfc3720_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    let zeros_32 = format!("crc32c 0x{}", "00".repeat(32));
    let ones_32 = format!("crc32c 0x{}", "FF".repeat(32));
    for (q, want_out, want_sub, forbidden) in [
        ("crc32c 123456789", "0xE3069283", "CRC-32C · Castagnoli · dec 3808858755 · utf8 · 9 B", &["123456789"][..]),
        ("CRC32C 0x313233343536373839", "0xE3069283", "CRC-32C · Castagnoli · dec 3808858755 · hex · 9 B", &["313233343536373839"][..]),
        (zeros_32.as_str(), "0x8A9136AA", "CRC-32C · Castagnoli · dec 2324772522 · hex · 32 B", &["00000000"][..]),
        (ones_32.as_str(), "0x62A8AB43", "CRC-32C · Castagnoli · dec 1655221059 · hex · 32 B", &["FFFFFFFF"][..]),
        ("crc32c 0x000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F",
            "0x46DD794E", "CRC-32C · Castagnoli · dec 1188919630 · hex · 32 B", &["00010203"][..]),
        ("crc32c 0x1F1E1D1C1B1A191817161514131211100F0E0D0C0B0A09080706050403020100",
            "0x113FDB5C", "CRC-32C · Castagnoli · dec 289397596 · hex · 32 B", &["1F1E1D1C"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong crc32c output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong crc32c subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "crc32c secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v28_b62_encodes_and_decodes_checked_u128() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("b62 0", "0", "Base62 · enc · dec 0 · 0x0 · 1 char"),
        ("b62 61", "z", "Base62 · enc · dec 61 · 0x3D · 1 char"),
        ("b62 62", "10", "Base62 · enc · dec 62 · 0x3E · 2 chars"),
        ("B62 0x3e", "10", "Base62 · enc · dec 62 · 0x3E · 2 chars"),
        ("b62 dec 10", "62", "Base62 · dec · 0x3E · 2 chars"),
        ("b62 340282366920938463463374607431768211455", "7n42DGM5Tflk9n8mt7Fhc7",
            "Base62 · enc · dec 340282366920938463463374607431768211455 · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 22 chars"),
        ("b62 dec 7n42DGM5Tflk9n8mt7Fhc7", "340282366920938463463374607431768211455",
            "Base62 · dec · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 22 chars"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b62 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b62 subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v28_z85_roundtrips_rfc32_vectors_without_dec_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("z85 enc 0x864FD26FB559F75B", "HelloWorld", "Z85 · enc · 8 B -> 10 chars · hex", &[][..]),
        ("Z85 DEC HelloWorld", "0x864FD26FB559F75B", "Z85 · dec · 10 chars -> 8 B · bin", &["HelloWorld"][..]),
        ("z85 enc 0x00000000", "00000", "Z85 · enc · 4 B -> 5 chars · hex", &[][..]),
        // Note: `"0x00000000"` inherently contains `'0'` runs, so only non-zero vectors assert forbidden substring absence.
        ("z85 dec 00000", "0x00000000", "Z85 · dec · 5 chars -> 4 B · bin", &[][..]),
        ("z85 enc 0xFFFFFFFF", "%nSc0", "Z85 · enc · 4 B -> 5 chars · hex", &[][..]),
        ("z85 dec %nSc0", "0xFFFFFFFF", "Z85 · dec · 5 chars -> 4 B · bin", &["%nSc0"][..]),
        ("z85 enc abcd", "vpA.S", "Z85 · enc · 4 B -> 5 chars · utf8", &[][..]),
        ("z85 dec vpA.S", "0x61626364", "Z85 · dec · 5 chars -> 4 B · utf8", &["vpA.S", "abcd"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong z85 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong z85 subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
}

#[test]
fn omniray_v28_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("crc32c", "crc32c", "checksum"),
        mk_test_desktop_app("b62", "b62", "base62"),
        mk_test_desktop_app("z85", "z85", "zeromq"),
    ]);
    for bare in ["crc32c", "crc32c   ", "CRC32C", "b62", "b62   ", "B62", "z85", "z85   ", "Z85"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["crc32c", "b62", "z85"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("crc32c 123456789", "0xE3069283"),
        ("b62 62", "10"),
        ("z85 enc 0x864FD26FB559F75B", "HelloWorld"),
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
fn omniray_v28_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("crc32c\u{3000}123456789", "0xE3069283"),
        ("crc32c\u{00A0}123456789", "0xE3069283"),
        ("b62\u{3000}62", "10"),
        ("b62\u{00A0}dec 10", "62"),
        ("z85\u{3000}enc 0x864FD26FB559F75B", "HelloWorld"),
        ("z85\u{00A0}dec HelloWorld", "0x864FD26FB559F75B"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "crc32c\u{3000}", "b62\u{00A0}", "z85\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v28_rejects_malformed_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_crc_txt = "a".repeat(OVERSIZED_CRC_Z85_BYTES);
    let big_crc_hex = "00".repeat(OVERSIZED_CRC_Z85_BYTES);
    let big_b62 = "1".repeat(OVERSIZED_B62_BYTES);
    let big_z85_enc = "a".repeat(1028);
    let big_z85_dec = "0".repeat(OVERSIZED_Z85_DEC_CHARS);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("crc32c {big_crc_txt}"), format!("crc32c 0x{big_crc_hex}"), format!("crc32c {big_max}"),
        format!("b62 {big_b62}"), format!("b62 dec {big_b62}"), format!("b62 {big_max}"),
        format!("z85 enc {big_z85_enc}"), format!("z85 enc 0x{big_crc_hex}"),
        format!("z85 dec {big_z85_dec}"), format!("z85 dec {big_max}"),
    ];
    for bad_q in [
        "crc32c", "crc32c   ", "crc32c \t ", "crc32c 0x", "crc32c 0x1", "crc32c 0xzz",
        "crc32c \u{202E}123456789", "crc32c 123\u{200B}456", "crc32c 123\x1b456",
        "crc32c \u{FEFF}123", "crc32c \u{061C}123", "crc32c 123\x07", "crc32c 123\u{0000}",
        "b62", "b62   ", "b62 dec", "b62 dec   ", "b62 -1", "b62 +1", "b62 abc",
        "b62 0x", "b62 0xzz", "b62 dec !@#", "b62 dec 1 0",
        "b62 340282366920938463463374607431768211456",
        "b62 0x100000000000000000000000000000000",
        "b62 dec 7n42DGM5Tflk9n8mt7Fhc8",
        "b62 \u{202E}62", "b62 6\u{200B}2", "b62 6\x1b2", "b62 \u{FEFF}62",
        "b62 \u{061C}62", "b62 62\x07", "b62 62\u{0000}", "b62 dec \u{202E}10",
        "z85", "z85   ", "z85 enc", "z85 dec", "z85 foo bar",
        "z85 enc abc", "z85 enc 0x", "z85 enc 0x12345", "z85 enc 0x123456",
        "z85 dec HelloWorl", "z85 dec %nSc1", "z85 dec #####", "z85 dec abcd~", "z85 dec ab cd",
        "z85 enc \u{202E}abcd", "z85 enc ab\u{200B}cd", "z85 enc ab\x1bcd",
        "z85 dec \u{FEFF}HelloWorld", "z85 dec \u{061C}HelloWorld",
        "z85 dec HelloWorld\x07", "z85 dec HelloWorld\u{0000}",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v28 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v28 query must not emit Calc");
    }
}

#[test]
fn omniray_v28_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let zeros_32 = format!("crc32c 0x{}", "00".repeat(32));
    let ones_32 = format!("crc32c 0x{}", "FF".repeat(32));
    let queries = [
        "crc32c 123456789", "CRC32C 0x313233343536373839",
        zeros_32.as_str(), ones_32.as_str(),
        "b62 0", "b62 61", "b62 62", "B62 0x3e", "b62 dec 10",
        "b62 340282366920938463463374607431768211455", "b62 dec 7n42DGM5Tflk9n8mt7Fhc7",
        "z85 enc 0x864FD26FB559F75B", "Z85 DEC HelloWorld",
        "z85 enc 0x00000000", "z85 dec 00000",
        "z85 enc 0xFFFFFFFF", "z85 dec %nSc0",
        "z85 enc abcd", "z85 dec vpA.S",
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
