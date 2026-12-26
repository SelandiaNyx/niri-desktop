//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 30 `omniray_dev`
//! v17 offline UUID v5, Base58, and combinatorics utilities (`uuid5`, `b58`, `comb`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v16.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values and non-brittle `contains(...)` checks
//! on `subtitle` so minor formatting adjustments do not cause false failures.

use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

// Matches `niridesk_sys::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES` (4096) + 1.
const OVERSIZED_LEN: usize = 4097;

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

fn is_canonical_bidi_or_invisible(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

fn assert_eval_valid(query: &str, eval: &OmniEvalResult) {
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v17 tool '{query}' must not emit a color swatch");
    for (field, text) in [("primary_output", &eval.primary_output), ("subtitle", &eval.subtitle)] {
        assert!(!text.chars().any(char::is_control), "{field} leaked control char for '{query}'");
        assert!(
            !text.chars().any(is_canonical_bidi_or_invisible),
            "{field} leaked Bidi/invisible char for '{query}'"
        );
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
    assert!(
        !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
        "{reason} (Apps mode) for '{query:?}': {app_hits:?}"
    );
    let eq_q = format!("={query}");
    let calc_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    assert!(
        !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
        "{reason} (Calc mode) for '{eq_q:?}': {calc_hits:?}"
    );
}

#[test]
fn omniray_v17_uuid5_matches_rfc_vectors_and_custom_namespace() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("uuid5-app", "UUID5 App", "rfc4122")]);

    for (q, want_uuid) in [
        ("uuid5 dns www.widgets.com", "21f7f8de-8051-5b89-8680-0195ef798b6a"),
        ("uuid5 dns python.org", "886313e1-3b8a-5372-9b90-0c9aee199e5d"),
        ("uuid5 url https://example.com", "4fd35a71-71ef-5a55-a9d9-aa75c889a6d0"),
        (
            "uuid5 12345678-1234-5678-1234-567812345678 hello",
            "3040a977-0bc7-53c9-9b25-a7f6d4b28885",
        ),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_uuid, "wrong uuid5 for '{q}'");
        }
    }
}

#[test]
fn omniray_v17_uuid5_rejects_invalid_namespace_and_bidi_controls() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "uuid5 dns", "uuid5 invalid www.widgets.com", "uuid5 not-a-uuid hello",
        "uuid5 12345678-1234-5678-1234-56781234567 hello",
        "uuid5 12345678-1234-5678-1234-56781234567g hello",
        "uuid5 dns bad\u{202E}name", "uuid5 dns bad\u{200B}name", "uuid5 dns \u{FEFF}name",
        "uuid5 dns \u{061C}name", "uuid5 dns \u{2066}name",
        "uuid5 dns bad\x1bname", "uuid5 dns bad\x07name", "uuid5 dns bad\u{0000}name",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed uuid5 query must not emit Calc");
    }
}

#[test]
fn omniray_v17_b58_encodes_decodes_and_auto_encodes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("b58-app", "Base58 App", "bitcoin")]);

    for (q, want_out) in [
        ("b58 enc Hello World!", "2NEpo7TZRRrLZSi2U"),
        ("b58 Hello World!", "2NEpo7TZRRrLZSi2U"),
        ("b58 dec 2NEpo7TZRRrLZSi2U", "Hello World!"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong b58 result for '{q}'");
        }
    }
}

#[test]
fn omniray_v17_b58_rejects_invalid_alphabet_non_utf8_and_bidi_safety() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "b58 enc", "b58 dec", "b58 dec 0", "b58 dec O", "b58 dec I", "b58 dec l",
        "b58 dec 2NEpo0TZRRrLZSi2U", "b58 dec 2NEpoOTZRRrLZSi2U",
        "b58 dec 2NEpoITZRRrLZSi2U", "b58 dec 2NEpolTZRRrLZSi2U",
        "b58 dec LUu",                                   // raw non-UTF-8 `\xff\xfe`
        "b58 dec 2Etw1oL7iQfQq", "b58 dec C3XMtn5",      // "abc\u{202E}def", "a\u{200B}b"
        "b58 dec 78R6yE", "b58 dec 4h3c55xfE5",          // "\u{FEFF}a", "abc\x1bdef"
        "b58 dec 2NEpo\u{202E}7TZ", "b58 dec 2NEpo\x1b7TZ",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid/disallowed b58 query must not emit Calc");
    }

    // Encode inputs carrying Bidi/control chars must either be rejected or sanitized cleanly.
    for tricky_q in ["b58 enc abc\u{202E}def", "b58 enc a\u{200B}b", "b58 enc \u{FEFF}a", "b58 enc abc\x1bdef"] {
        for hits in [
            build_omni_items(&model, OmniMode::Apps, tricky_q),
            build_omni_items(&model, OmniMode::Calc, &format!("={tricky_q}")),
        ] {
            for item in hits {
                if let OmniItem::Calc(eval) = item {
                    assert_eval_valid(tricky_q, &eval);
                }
            }
        }
    }
}

#[test]
fn omniray_v17_comb_computes_exact_values_and_subtitle_details() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("comb-app", "Comb App", "binomial")]);

    for (q, want_out, want_c_tag, want_p_tag, want_p_val) in [
        ("comb 52 5", "2598960", "C(52,5)", "P(52,5)", Some("311875200")),
        ("comb 0 0", "1", "C(0,0)", "P(0,0)", Some("1")),
        ("comb 100 2", "4950", "C(100,2)", "P(100,2)", Some("9900")),
        ("comb 128 1", "128", "C(128,1)", "P(128,1)", Some("128")),
        ("comb 128 128", "1", "C(128,128)", "P(128,128)", None),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_out, "wrong comb output for '{q}'");
            assert!(
                eval.subtitle.contains(want_c_tag) && eval.subtitle.contains(want_p_tag),
                "expected '{want_c_tag}' and '{want_p_tag}' in subtitle for '{q}', got {:?}",
                eval.subtitle
            );
            if let Some(p_val) = want_p_val {
                assert!(
                    eval.subtitle.contains(p_val),
                    "expected permutation '{p_val}' in subtitle for '{q}', got {:?}",
                    eval.subtitle
                );
            }
        }
    }
}

#[test]
fn omniray_v17_comb_rejects_out_of_range_and_malformed_args() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "comb 5", "comb 5 6", "comb 0 1", "comb 129 1", "comb 129 0", "comb 200 10",
        "comb -1 0", "comb 5 -1", "comb 5 2 1", "comb abc 2", "comb 5 xyz", "comb 5\u{202E} 2",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid comb query must not emit Calc");
    }
}

#[test]
fn omniray_v17_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("uuid5", "uuid5", "rfc4122"),
        mk_test_desktop_app("b58", "b58", "base58"),
        mk_test_desktop_app("comb", "comb", "binomial"),
    ]);

    for bare in ["uuid5", "uuid5   ", "b58", "b58   ", "comb", "comb   "] {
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

    for palette_q in ["uuid5", "b58", "comb"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v17_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);
    let big_b58 = "2".repeat(OVERSIZED_LEN);

    for q in [
        format!("uuid5 dns {big_text}"),
        format!("b58 enc {big_text}"),
        format!("b58 dec {big_b58}"),
        format!("comb {big_text} 1"),
    ] {
        assert_no_calc_in_apps_or_eq(&model, &q, "oversized query must not emit Calc");
    }
}

#[test]
fn omniray_v17_clipboard_and_command_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "uuid5 dns www.widgets.com",
        "uuid5 dns python.org",
        "b58 enc Hello World!",
        "b58 dec 2NEpo7TZRRrLZSi2U",
        "comb 52 5",
        "comb 0 0",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode leaked Calc for '{q}'"
        );
        for prefix in [">", ":", ";", ".", "!"] {
            let prefixed = format!("{prefix}{q}");
            let hits = build_omni_items(&model, OmniMode::Apps, &prefixed);
            assert!(
                !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
                "power prefix '{prefix}' leaked Calc for '{prefixed}'"
            );
        }
    }
}
