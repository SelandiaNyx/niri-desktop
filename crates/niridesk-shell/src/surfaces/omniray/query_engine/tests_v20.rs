//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v20 offline utilities (`uuid7`, `crc16`, `endian`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v19.rs` to stay within file-size
//! limits. Verifies exact `OmniEvalResult` outputs, zero raw-text echo, non-ASCII whitespace
//! (`\u{3000}`, `\u{00A0}`) non-panic behavior, and `validate_single_language_copy` purity under
//! both `UiLocale::ZhCn` and `UiLocale::EnUs`.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
const RFC9562_UUID7: &str = "017f22e2-79b0-7cc3-98c4-dc0c0c07398f";

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(),
        name_zh: None, generic_name: None, comment_en: None, comment_zh: None,
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(), exec_argv: vec![id.to_string()],
        working_dir: None, terminal: false,
        categories: vec!["System".to_string()], keywords: vec![keyword.to_string()],
        startup_wm_class: None, prefers_dgpu: false,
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
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v20 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(!text.chars().any(is_bidi_or_invisible_format), "{field} leaked Bidi char for '{query}'");
    }
}

fn assert_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert_eval_valid(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else {
        panic!("expected Calc for '{eq_q}', got {eq_hits:?}");
    };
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

fn is_canonical_uuid7(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-' && bytes[13] == b'-' && bytes[18] == b'-' && bytes[23] == b'-'
        && bytes[14] == b'7' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes.iter().enumerate().all(|(idx, &b)| {
            matches!(idx, 8 | 13 | 18 | 23) || b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
        })
}

#[test]
fn omniray_v20_uuid7_generates_and_decodes_rfc9562_vector() {
    let model = mk_test_shell_model(Vec::new());
    let made_bare = assert_calc_top(&model, "uuid7");
    let made_bare_eq = assert_eq_mode_calc_top(&model, "uuid7");
    let made_new = assert_calc_top(&model, "uuid7 new");
    let made_new_eq = assert_eq_mode_calc_top(&model, "uuid7 new");
    for made in [&made_bare, &made_bare_eq, &made_new, &made_new_eq] {
        assert!(is_canonical_uuid7(&made.primary_output), "bad UUID v7: {:?}", made.primary_output);
        for part in ["UUID v7 generated", "ms ", "rand_a 0x", "rand_b 0x"] {
            assert!(made.subtitle.contains(part), "missing '{part}' in {:?}", made.subtitle);
        }
    }
    assert_ne!(made_bare.primary_output, made_new.primary_output, "CSPRNG UUIDs must differ");

    let roundtrip = assert_calc_top(&model, &format!("uuid7 {}", made_new.primary_output));
    assert!(roundtrip.subtitle.starts_with("UUID v7 decoded · ms "));
    assert!(roundtrip.subtitle.contains(made_new.primary_output.as_str()));

    let want_sub = "UUID v7 decoded · ms 1645557742000 · rand_a 0xcc3 · rand_b 0x18c4dc0c0c07398f · 017f22e2-79b0-7cc3-98c4-dc0c0c07398f";
    let dec_q = format!("uuid7 {RFC9562_UUID7}");
    for eval in [assert_calc_top(&model, &dec_q), assert_eq_mode_calc_top(&model, &dec_q)] {
        assert_eq!(eval.primary_output, "2022-02-22T19:22:22.000Z");
        assert_eq!(eval.subtitle, want_sub);
    }

    let upper_q = format!("uuid7 {}", RFC9562_UUID7.to_ascii_uppercase());
    assert_eq!(assert_calc_top(&model, &upper_q).primary_output, "2022-02-22T19:22:22.000Z");
}

#[test]
fn omniray_v20_crc16_matches_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    let want_sub = "CRC-16 · CCITT-FALSE 0x29B1 · MODBUS 0x4B37 · XMODEM 0x31C3 · 9 B";
    for eval in [assert_calc_top(&model, "crc16 123456789"), assert_eq_mode_calc_top(&model, "crc16 123456789")] {
        assert_eq!(eval.primary_output, "0x29B1");
        assert_eq!(eval.subtitle, want_sub);
    }

    let secret = "s3cr3t-token-99";
    let secret_q = format!("crc16 {secret}");
    for eval in [assert_calc_top(&model, &secret_q), assert_eq_mode_calc_top(&model, &secret_q)] {
        assert!(eval.primary_output.starts_with("0x") && eval.primary_output.len() == 6);
        assert!(eval.subtitle.contains("CRC-16 · CCITT-FALSE 0x"));
        assert!(eval.subtitle.contains("MODBUS 0x") && eval.subtitle.contains("XMODEM 0x"));
        assert!(eval.subtitle.ends_with(&format!(" · {} B", secret.len())));
        assert!(!eval.primary_output.contains(secret) && !eval.subtitle.contains(secret), "crc16 echoed raw text");
    }
}

#[test]
fn omniray_v20_endian_swaps_and_formats_float_and_signed_views() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        (
            "endian 0x1234",
            "0x3412",
            "u16 · BE 4660 (i16 4660) · LE 13330 (i16 13330)",
        ),
        (
            "endian 0x12345678",
            "0x78563412",
            "u32 · BE 305419896 (i32 305419896) · LE 2018915346 (i32 2018915346) · f32 BE 5.690457e-28 / LE 1.737824e34",
        ),
        (
            "endian 0x3F800000",
            "0x0000803F",
            "u32 · BE 1065353216 (i32 1065353216) · LE 32831 (i32 32831) · f32 BE 1.0 / LE 4.600603e-41",
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong endian output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong endian subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v20_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("crc16", "crc16", "checksum"),
        mk_test_desktop_app("endian", "endian", "byteswap"),
    ]);

    for bare in ["crc16", "crc16   ", "endian", "endian   "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in ["crc16", "endian", "uuid7"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }

    let dec_q = format!("uuid7 {RFC9562_UUID7}");
    for q in ["uuid7", "uuid7 new", dec_q.as_str(), "crc16 123456789", "endian 0x12345678"] {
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
fn omniray_v20_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    let uuid_nbsp = format!("uuid7\u{00A0}{RFC9562_UUID7}");
    let uuid_cjk = format!("uuid7\u{3000}{RFC9562_UUID7}");

    for (q, want_out) in [
        ("crc16\u{3000}123456789", "0x29B1"), ("crc16\u{00A0}123456789", "0x29B1"),
        ("endian\u{3000}0x1234", "0x3412"), ("endian\u{00A0}0x3F800000", "0x0000803F"),
        (uuid_nbsp.as_str(), "2022-02-22T19:22:22.000Z"), (uuid_cjk.as_str(), "2022-02-22T19:22:22.000Z"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    assert!(is_canonical_uuid7(&assert_calc_top(&model, "uuid7\u{3000}new").primary_output));
    assert!(is_canonical_uuid7(&assert_eq_mode_calc_top(&model, "uuid7\u{00A0}new").primary_output));

    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "crc16\u{3000}", "endian\u{00A0}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }

    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v20_rejects_malformed_bidi_control_and_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let oversized = [format!("uuid7 {big_text}"), format!("crc16 {big_text}"), format!("endian 0x{big_text}")];

    for bad_q in [
        "uuid7 017f22e2-79b0-4cc3-98c4-dc0c0c07398f", "uuid7 017f22e2-79b0-7cc3-c8c4-dc0c0c07398f",
        "uuid7 not-a-uuid", "uuid7 new extra", "crc16", "crc16   ", "endian", "endian   ",
        "endian 12345678", "endian 0x123", "endian 0x123456", "endian 0xZZZZ",
        "uuid7 \u{202E}new", "crc16 foo\u{200B}bar", "crc16 \u{FEFF}123456789",
        "crc16 foo\x1bbar", "crc16 foo\u{0000}bar", "endian \u{061C}0x1234", "endian 0x1234\x07",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v20 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v20 query must not emit Calc");
    }
}

#[test]
fn omniray_v20_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let dec_q = format!("uuid7 {RFC9562_UUID7}");
    let queries = [
        "uuid7", "uuid7 new", dec_q.as_str(), "crc16 123456789", "crc16 你好",
        "endian 0x1234", "endian 0x12345678", "endian 0x3F800000",
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        model.snapshot.locale = loc;
        for q in queries {
            let eval = assert_calc_top(&model, q);
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &eval.primary_output), Ok(()),
                "primary_output failed EnUs purity under {loc:?} for '{q}': {:?}", eval.primary_output
            );
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &eval.subtitle), Ok(()),
                "subtitle failed EnUs purity under {loc:?} for '{q}': {:?}", eval.subtitle
            );
        }
    }
}
