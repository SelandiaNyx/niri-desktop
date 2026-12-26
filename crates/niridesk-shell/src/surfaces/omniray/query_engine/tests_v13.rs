//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 26 `omniray_dev`
//! v13 offline encoding, JSON, and Roman numeral utilities (`b32`, `json`, `roman`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v12.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values and `contains(...)` on `subtitle` so
//! minor formatting tweaks remain non-brittle.

use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

const OVERSIZED_LEN: usize = 4097;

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
        assert!(
            !text.chars().any(char::is_control),
            "{field} for '{query}' leaked control char: {text:?}"
        );
        assert!(
            !text.chars().any(is_canonical_bidi_or_invisible),
            "{field} for '{query}' leaked Bidi/invisible char: {text:?}"
        );
    }
}

fn assert_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v13 tool '{query}' must not emit a color swatch");
    assert_no_unsafe_output_chars(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str) -> OmniEvalResult {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else {
        panic!("expected Calc for '{eq_q}', got {eq_hits:?}");
    };
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{eq_q}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{eq_q}'");
    assert!(eval.color.is_none(), "offline v13 Calc query '{eq_q}' must not emit a color swatch");
    assert_no_unsafe_output_chars(&eq_q, eval);
    eval.clone()
}

#[test]
fn omniray_v13_b32_encodes_and_decodes_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("b32-app", "B32 App", "b32")]);

    let enc = assert_calc_top(&model, "b32 enc hello");
    assert_eq!(enc.primary_output, "NBSWY3DP");
    let enc_eq = assert_eq_mode_calc_top(&model, "b32 enc hello");
    assert_eq!(enc_eq.primary_output, "NBSWY3DP");

    let dec = assert_calc_top(&model, "b32 dec NBSWY3DP");
    assert_eq!(dec.primary_output, "hello");
    let dec_eq = assert_eq_mode_calc_top(&model, "b32 dec NBSWY3DP");
    assert_eq!(dec_eq.primary_output, "hello");
}

#[test]
fn omniray_v13_json_minifies_and_reports_type_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("json-app", "JSON App", "json")]);
    let query = r#"json { "a": 1, "b": [2, 3] }"#;

    for eval in [assert_calc_top(&model, query), assert_eq_mode_calc_top(&model, query)] {
        assert_eq!(eval.primary_output, r#"{"a":1,"b":[2,3]}"#);
        assert!(
            eval.subtitle.contains("object"),
            "expected \"object\" in json subtitle, got {:?}",
            eval.subtitle
        );
    }
}

#[test]
fn omniray_v13_roman_converts_both_directions_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("roman-app", "Roman App", "roman")]);

    let to_roman = assert_calc_top(&model, "roman 2026");
    assert_eq!(to_roman.primary_output, "MMXXVI");
    let to_roman_eq = assert_eq_mode_calc_top(&model, "roman 2026");
    assert_eq!(to_roman_eq.primary_output, "MMXXVI");

    let from_roman = assert_calc_top(&model, "roman mmxxvi");
    assert_eq!(from_roman.primary_output, "2026");
    let from_roman_eq = assert_eq_mode_calc_top(&model, "roman mmxxvi");
    assert_eq!(from_roman_eq.primary_output, "2026");
}

#[test]
fn omniray_v13_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("b32", "b32", "base32"),
        mk_test_desktop_app("json", "json", "format"),
        mk_test_desktop_app("roman", "roman", "numeral"),
    ]);

    for bare in ["b32", "b32   ", "json", "json   ", "roman", "roman   "] {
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

    for palette_q in ["b32", "json", "roman"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v13_b32_dec_strips_control_and_bidi_and_rejects_invalid_inputs() {
    let model = mk_test_shell_model(Vec::new());

    // Decoded payload containing U+202E + ESC must strip controls/Bidi to "ab".
    let encoded_dirty_q = "b32 dec MHRIBLQ3MI======";
    let eval = assert_calc_top(&model, encoded_dirty_q);
    assert_eq!(eval.primary_output, "ab");
    let eq_eval = assert_eq_mode_calc_top(&model, encoded_dirty_q);
    assert_eq!(eq_eval.primary_output, "ab");

    for bad_q in [
        "b32 dec NBSW\u{202E}\u{200B}\u{FEFF}Y3\x1b\x07DP",
        "b32 dec \u{202E}\u{200B}\u{2066}\u{FEFF}",
        "b32 dec \x1b\x00\x07\x1f",
        "b32 dec \u{061C}\u{200F}\u{202A}\u{2060}\x1b",
        "roman IIII",
        "json {bad}",
    ] {
        let app_hits = build_omni_items(&model, OmniMode::Apps, bad_q);
        assert!(
            !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "invalid/empty query '{bad_q:?}' must not emit Calc: {app_hits:?}"
        );
        let eq_q = format!("={bad_q}");
        let calc_hits = build_omni_items(&model, OmniMode::Calc, &eq_q);
        assert!(
            !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "invalid/empty Calc query '{eq_q:?}' must not emit Calc: {calc_hits:?}"
        );
    }
}

#[test]
fn omniray_v13_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_payload = "a".repeat(OVERSIZED_LEN);
    let big_b32 = "A".repeat(OVERSIZED_LEN);

    for q in [
        format!("b32 enc {big_payload}"),
        format!("b32 dec {big_b32}"),
        format!(r#"json "{big_payload}""#),
        format!("roman {big_payload}"),
    ] {
        let app_hits = build_omni_items(&model, OmniMode::Apps, &q);
        assert!(
            !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "oversized query must not emit Calc"
        );
        let eq_q = format!("={q}");
        let calc_hits = build_omni_items(&model, OmniMode::Calc, &eq_q);
        assert!(
            !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "oversized Calc query must not emit Calc"
        );
    }
}

#[test]
fn omniray_v13_clipboard_and_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "b32 enc hello",
        "b32 dec NBSWY3DP",
        r#"json { "a": 1, "b": [2, 3] }"#,
        "roman 2026",
        "roman mmxxvi",
    ];
    let prefixes = [">", ":", ";", ".", "!"];

    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode leaked Calc for '{q}'"
        );
        for prefix in prefixes {
            let prefixed = format!("{prefix}{q}");
            let hits = build_omni_items(&model, OmniMode::Apps, &prefixed);
            assert!(
                !hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
                "power prefix '{prefix}' leaked Calc for '{prefixed}'"
            );
        }
    }
}
