//! End-to-end Omni-Ray query, bare-word anti-hijack, Unicode whitespace, locale purity, and
//! safety tests for `omniray_dev` v29 offline utilities (`crc64`, `vlq`, `b36`).
//! Verifies exact `OmniEvalResult` outputs, zero raw-input echo on `crc64`,
//! non-ASCII whitespace non-panic behavior, and `validate_single_language_copy` purity.

use niridesk_design::validate_single_language_copy;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;
// Matches `hash_radix_tools` payload caps: CRC-64/XZ (1024 B), VLQ (19 B), Base36 (128 B).
const OVERSIZED_CRC64_BYTES: usize = 1025;
const OVERSIZED_B36_LEN: usize = 129;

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
    assert!(eval.color.is_none(), "offline v29 tool '{query}' must not emit a color swatch");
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
fn omniray_v29_crc64_computes_xz_vectors_without_raw_echo() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub, forbidden) in [
        ("crc64 123456789", "0x995DC9BBDF1939FA", "CRC-64/XZ · dec 11051210869376104954 · utf8 · 9 B", &["123456789"][..]),
        ("CRC64 0x313233343536373839", "0x995DC9BBDF1939FA", "CRC-64/XZ · dec 11051210869376104954 · hex · 9 B", &["313233343536373839"][..]),
        ("crc64 0X61", "0x330284772E652B05", "CRC-64/XZ · dec 3675645893302102789 · hex · 1 B", &["0X61"][..]),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong crc64 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong crc64 subtitle for '{q}'");
            assert_no_echo(q, &eval, forbidden);
        }
    }
    let secret_q = "crc64 secret-token-99";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_no_echo(secret_q, &eval, &["secret-token-99", "secret-token"]);
    }
}

#[test]
fn omniray_v29_vlq_roundtrips_midi_and_u128_max_vectors() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("vlq 0", "0x00", "VLQ · enc · dec 0 · 1 B"),
        ("vlq dec 0x00", "0", "VLQ · dec · 0x0 · 1 B"),
        ("vlq 127", "0x7F", "VLQ · enc · dec 127 · 1 B"),
        ("vlq dec 0x7f", "127", "VLQ · dec · 0x7F · 1 B"),
        ("vlq 128", "0x8100", "VLQ · enc · dec 128 · 2 B"),
        ("vlq dec 0x8100", "128", "VLQ · dec · 0x80 · 2 B"),
        ("vlq 16383", "0xFF7F", "VLQ · enc · dec 16383 · 2 B"),
        ("vlq dec 0xFF7F", "16383", "VLQ · dec · 0x3FFF · 2 B"),
        ("vlq 16384", "0x818000", "VLQ · enc · dec 16384 · 3 B"),
        ("VLQ DEC 0X818000", "16384", "VLQ · dec · 0x4000 · 3 B"),
        ("VLQ 0x0FFFFFFF", "0xFFFFFF7F", "VLQ · enc · dec 268435455 · 4 B"),
        ("vlq dec 0xFFFFFF7F", "268435455", "VLQ · dec · 0xFFFFFFF · 4 B"),
        ("vlq 340282366920938463463374607431768211455", "0x83FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF7F",
            "VLQ · enc · dec 340282366920938463463374607431768211455 · 19 B"),
        ("vlq dec 0x83FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF7F", "340282366920938463463374607431768211455",
            "VLQ · dec · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 19 B"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong vlq output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong vlq subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v29_b36_encodes_and_decodes_checked_u128() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out, want_sub) in [
        ("b36 0", "0", "Base36 · enc · dec 0 · 0x0 · 1 char"),
        ("b36 10", "a", "Base36 · enc · dec 10 · 0xA · 1 char"),
        ("b36 35", "z", "Base36 · enc · dec 35 · 0x23 · 1 char"),
        ("B36 DEC Z", "35", "Base36 · dec · 0x23 · 1 char"),
        ("b36 36", "10", "Base36 · enc · dec 36 · 0x24 · 2 chars"),
        ("b36 dec 10", "36", "Base36 · dec · 0x24 · 2 chars"),
        ("b36 340282366920938463463374607431768211455", "f5lxx1zz5pnorynqglhzmsp33",
            "Base36 · enc · dec 340282366920938463463374607431768211455 · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 25 chars"),
        ("b36 dec f5lxx1zz5pnorynqglhzmsp33", "340282366920938463463374607431768211455",
            "Base36 · dec · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 25 chars"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b36 output for '{q}'");
            assert_eq!(eval.subtitle, want_sub, "wrong b36 subtitle for '{q}'");
        }
    }
}

#[test]
fn omniray_v29_bare_keywords_never_hijack_and_modes_stay_isolated() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("crc64", "crc64", "checksum"),
        mk_test_desktop_app("vlq", "vlq", "midi"),
        mk_test_desktop_app("b36", "b36", "base36"),
    ]);
    for bare in ["crc64", "crc64   ", "CRC64", "vlq", "vlq   ", "VLQ", "b36", "b36   ", "B36"] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(!hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "bare '{bare}' emitted Calc: {hits:?}");
        let expected_name = bare.trim().to_ascii_lowercase();
        assert!(matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected app '{expected_name}' #1 for bare '{bare}', got {hits:?}");
    }
    for palette_q in ["crc64", "vlq", "b36"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "palette leaked Calc for '{palette_q}'");
    }
    for (q, want_out) in [
        ("crc64 123456789", "0x995DC9BBDF1939FA"),
        ("vlq 128", "0x8100"),
        ("b36 36", "10"),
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
fn omniray_v29_unicode_whitespace_never_panics_and_math_stays_intact() {
    let model = mk_test_shell_model(Vec::new());
    for (q, want_out) in [
        ("crc64\u{3000}123456789", "0x995DC9BBDF1939FA"),
        ("crc64\u{00A0}123456789", "0x995DC9BBDF1939FA"),
        ("vlq\u{3000}128", "0x8100"),
        ("vlq\u{00A0}dec 0x8100", "128"),
        ("b36\u{3000}36", "10"),
        ("b36\u{00A0}dec 10", "36"),
    ] {
        assert_eq!(assert_calc_top(&model, q).primary_output, want_out, "Apps failed for '{q:?}'");
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, want_out, "Calc failed for '{q:?}'");
    }
    for harmless in ["foo\u{3000}bar", "foo\u{00A0}bar", "crc64\u{3000}", "vlq\u{00A0}", "b36\u{3000}"] {
        assert_no_calc_in_apps_or_eq(&model, harmless, "Unicode whitespace split must not panic");
    }
    let math_eval = assert_eq_mode_calc_top(&model, "1+1");
    assert_eq!(math_eval.primary_output, "2");
    assert_eq!(math_eval.subtitle, "HEX 0x2 · OCT 0o2 · BIN 0b10");
}

#[test]
fn omniray_v29_rejects_malformed_overflow_bidi_control_and_oversized() {
    let model = mk_test_shell_model(Vec::new());
    let big_crc_txt = "a".repeat(OVERSIZED_CRC64_BYTES);
    let big_crc_hex = "00".repeat(OVERSIZED_CRC64_BYTES);
    let big_vlq_hex = format!("{}00", "81".repeat(19));
    let big_b36 = "1".repeat(OVERSIZED_B36_LEN);
    let big_max = "1".repeat(OVERSIZED_LEN);
    let oversized = [
        format!("crc64 {big_crc_txt}"), format!("crc64 0x{big_crc_hex}"), format!("crc64 {big_max}"),
        format!("vlq dec 0x{big_vlq_hex}"), format!("vlq {big_max}"),
        format!("b36 {big_b36}"), format!("b36 dec {big_b36}"), format!("b36 {big_max}"),
    ];
    for bad_q in [
        "crc64", "crc64   ", "crc64 \t ", "crc64 0x", "crc64 0x1", "crc64 0xzz",
        "crc64 \u{202E}123456789", "crc64 123\u{200B}456", "crc64 123\x1b456",
        "crc64 \u{FEFF}123", "crc64 \u{061C}123", "crc64 123\x07", "crc64 123\u{0000}",
        "vlq", "vlq   ", "vlq dec", "vlq dec   ", "vlq -1", "vlq +1", "vlq abc",
        "vlq 0x", "vlq 0xzz", "vlq dec 128", "vlq dec 0x", "vlq dec 0x1", "vlq dec 0xzz",
        "vlq dec 0x80", "vlq dec 0x8180", "vlq dec 0x7F00", "vlq dec 0x0000",
        "vlq dec 0x8000", "vlq dec 0x807F",
        "vlq 340282366920938463463374607431768211456",
        "vlq 0x100000000000000000000000000000000",
        "vlq dec 0x84808080808080808080808080808080808000",
        "vlq \u{202E}128", "vlq 1\u{200B}28", "vlq 1\x1b28", "vlq \u{FEFF}128",
        "vlq \u{061C}128", "vlq 128\x07", "vlq 128\u{0000}", "vlq dec \u{202E}0x8100",
        "b36", "b36   ", "b36 dec", "b36 dec   ", "b36 -1", "b36 +1", "b36 abc",
        "b36 0x", "b36 0xzz", "b36 dec !@#", "b36 dec 1 0",
        "b36 340282366920938463463374607431768211456",
        "b36 0x100000000000000000000000000000000",
        "b36 dec f5lxx1zz5pnorynqglhzmsp34",
        "b36 \u{202E}36", "b36 3\u{200B}6", "b36 3\x1b6", "b36 \u{FEFF}36",
        "b36 \u{061C}36", "b36 36\x07", "b36 36\u{0000}", "b36 dec \u{202E}10",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed v29 query must not emit Calc");
    }
    for q in &oversized {
        assert_no_calc_in_apps_or_eq(&model, q, "oversized v29 query must not emit Calc");
    }
}

#[test]
fn omniray_v29_outputs_pass_single_language_purity_in_both_locales() {
    let mut model = mk_test_shell_model(Vec::new());
    let queries = [
        "crc64 123456789", "CRC64 0x313233343536373839", "crc64 0X61",
        "vlq 0", "vlq dec 0x00", "vlq 127", "vlq dec 0x7f",
        "vlq 128", "vlq dec 0x8100", "vlq 16383", "vlq dec 0xFF7F",
        "vlq 16384", "VLQ DEC 0X818000", "VLQ 0x0FFFFFFF", "vlq dec 0xFFFFFF7F",
        "vlq 340282366920938463463374607431768211455",
        "vlq dec 0x83FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF7F",
        "b36 0", "b36 10", "b36 35", "B36 DEC Z", "b36 36", "b36 dec 10",
        "b36 340282366920938463463374607431768211455", "b36 dec f5lxx1zz5pnorynqglhzmsp33",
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
