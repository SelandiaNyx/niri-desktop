//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 22 `omniray_dev`
//! v9 offline data/network tools (`ip`, `bits`, `hex`).
//!
//! Kept separate from `tests.rs`, `tests_v7.rs`, and `tests_v8.rs` to stay within size limits.

use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(),
        exec_argv: vec![id.to_string()],
        working_dir: None,
        terminal: false,
        categories: vec!["System".to_string()],
        keywords: vec![keyword.to_string()],
        startup_wm_class: None,
        prefers_dgpu: false,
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

fn is_canonical_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn assert_no_unsafe_output_chars(query: &str, eval: &OmniEvalResult) {
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} for '{query}' leaked control char: {text:?}");
        assert!(!text.chars().any(is_canonical_bidi_or_invisible), "{field} for '{query}' leaked Bidi/invisible char: {text:?}");
    }
}

fn assert_calc_top(model: &ShellModel, query: &str) -> String {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v9 tool '{query}' must not emit a color swatch");
    assert_no_unsafe_output_chars(query, eval);
    format!("{} {}", eval.primary_output, eval.subtitle)
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))), "expected Calc for '{eq_q}', got {eq_hits:?}");
}

#[test]
fn omniray_v9_ip_classifies_ipv4_and_ipv6_with_ptr_and_numeric_forms() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ip-app", "IP App", "ip")]);

    let rfc1918 = assert_calc_top(&model, "ip 10.0.0.5").to_ascii_lowercase();
    assert!(
        rfc1918.contains("private")
            && rfc1918.contains("167772165")
            && (rfc1918.contains("0x0a000005") || rfc1918.contains("0xa000005"))
            && rfc1918.contains("5.0.0.10.in-addr.arpa"),
        "unexpected RFC 1918 output: {rfc1918}"
    );

    let cgnat = assert_calc_top(&model, "ip 100.64.0.1").to_ascii_lowercase();
    assert!(
        cgnat.contains("cgnat")
            && cgnat.contains("1681915905")
            && cgnat.contains("0x64400001")
            && cgnat.contains("1.0.64.100.in-addr.arpa"),
        "unexpected CGNAT output: {cgnat}"
    );

    let loopback = assert_calc_top(&model, "ip ::1").to_ascii_lowercase();
    assert!(
        loopback.contains("loopback") && loopback.contains("1.0.0.0") && loopback.contains("ip6.arpa"),
        "unexpected IPv6 loopback output: {loopback}"
    );

    let doc_v6 = assert_calc_top(&model, "ip 2001:db8::1").to_ascii_lowercase();
    assert!(
        doc_v6.contains("doc") && doc_v6.contains("8.b.d.0.1.0.0.2.ip6.arpa"),
        "unexpected IPv6 documentation output: {doc_v6}"
    );

    for q in ["ip 10.0.0.5", "ip 100.64.0.1", "ip ::1", "ip 2001:db8::1"] {
        assert_eq_mode_calc_top(&model, q);
    }
}

#[test]
fn omniray_v9_bits_inspects_hex_and_decimal_values() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("bits-app", "Bits App", "bits")]);

    let hex_val = assert_calc_top(&model, "bits 0x2a").to_ascii_lowercase();
    let has_bin_2a = hex_val.contains("0010 1010")
        || hex_val.contains("0010_1010")
        || hex_val.contains("10 1010")
        || hex_val.contains("10_1010")
        || hex_val.contains("101010");
    assert!(
        hex_val.contains("42") && hex_val.contains("0x") && hex_val.contains("2a") && has_bin_2a && hex_val.contains('3'),
        "unexpected bits 0x2a output: {hex_val}"
    );

    let dec_val = assert_calc_top(&model, "bits 255").to_ascii_lowercase();
    assert!(
        dec_val.contains("255") && dec_val.contains("ff") && dec_val.contains("1111") && dec_val.contains('8'),
        "unexpected bits 255 output: {dec_val}"
    );

    assert_eq_mode_calc_top(&model, "bits 0x2a");
    assert_eq_mode_calc_top(&model, "bits 255");
}

#[test]
fn omniray_v9_hex_encodes_and_decodes_utf8_safely() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("hex-app", "Hex App", "hex")]);

    let encoded = assert_calc_top(&model, "hex enc hello");
    assert!(encoded.contains("68656c6c6f"), "expected lowercase hex for 'hello', got: {encoded}");

    let decoded = assert_calc_top(&model, "hex dec 68 69");
    assert!(decoded.contains("hi"), "expected decoded UTF-8 'hi', got: {decoded}");

    assert_eq_mode_calc_top(&model, "hex enc hello");
    assert_eq_mode_calc_top(&model, "hex dec 68 69");
}

#[test]
fn omniray_v9_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("ip", "ip", "network"),
        mk_test_desktop_app("bits", "bits", "binary"),
        mk_test_desktop_app("hex", "hex", "encoding"),
    ]);

    for bare in ["ip", "ip   ", "bits", "bits   ", "hex", "hex   "] {
        let hits = build_omni_items(&model, OmniMode::Apps, bare);
        assert!(
            !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "bare keyword '{bare}' must never emit Calc item: {hits:?}"
        );
        let expected_name = bare.trim();
        assert!(
            matches!(hits.first(), Some(OmniItem::App(app)) if app.name_en == expected_name),
            "expected matching app '{expected_name}' ranked #1 for bare '{bare}', got {hits:?}"
        );
    }

    for palette_q in ["ip", "bits", "hex"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v9_blocks_unsafe_hex_bytes_and_rejects_invalid_inputs() {
    let model = mk_test_shell_model(Vec::new());

    for (mode, q) in [
        (OmniMode::Apps, "hex dec 1b 00 e2 80 ae"),
        (OmniMode::Calc, "=hex dec 1b 00 e2 80 ae"),
    ] {
        for item in build_omni_items(&model, mode, q) {
            if let OmniItem::Calc(eval) = item {
                assert_no_unsafe_output_chars(q, &eval);
                for text in [&eval.primary_output, &eval.subtitle] {
                    assert!(
                        !text.contains('\x1b') && !text.contains('\0') && !text.contains('\u{202e}'),
                        "unsafe byte leaked for '{q}': {text:?}"
                    );
                }
            }
        }
    }

    for bad_q in ["ip not-an-ip", "bits zzz", "hex bad"] {
        let app_hits = build_omni_items(&model, OmniMode::Apps, bad_q);
        assert!(!app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "invalid query '{bad_q}' emitted Calc: {app_hits:?}");
        let eq_q = format!("={bad_q}");
        let calc_hits = build_omni_items(&model, OmniMode::Calc, &eq_q);
        assert!(!calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "invalid Calc query '{eq_q}' emitted Calc: {calc_hits:?}");
    }
}

#[test]
fn omniray_v9_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "ip 10.0.0.5",
        "ip 100.64.0.1",
        "ip ::1",
        "ip 2001:db8::1",
        "bits 0x2a",
        "bits 255",
        "hex enc hello",
        "hex dec 68 69",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(!clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "clipboard mode leaked Calc for '{q}'");
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(!cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))), "command prefix leaked Calc for '{cmd_q}'");
    }
}
