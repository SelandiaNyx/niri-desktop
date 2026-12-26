//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 24 `omniray_dev`
//! v11 offline developer format tools (`slug`, `glob`, `ieee`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v10.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values (or numeric equivalence for `ieee`
//! hex-to-float output) and `contains(...)` on `subtitle` so punctuation tweaks remain non-brittle.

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
        assert!(!text.chars().any(char::is_control), "{field} for '{query}' leaked control char: {text:?}");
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
    assert!(
        eval.color.is_none(),
        "offline v11 tool '{query}' must not emit a color swatch"
    );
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
    assert!(eval.color.is_none(), "offline v11 Calc query '{eq_q}' must not emit a color swatch");
    assert_no_unsafe_output_chars(&eq_q, eval);
    eval.clone()
}

#[test]
fn omniray_v11_slug_generates_ascii_slug_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("slug-app", "Slug App", "slug")]);

    let eval = assert_calc_top(&model, "slug Hello, World! v2");
    assert_eq!(eval.primary_output, "hello-world-v2");
    let eq_eval = assert_eq_mode_calc_top(&model, "slug Hello, World! v2");
    assert_eq!(eq_eval.primary_output, "hello-world-v2");
}

#[test]
fn omniray_v11_glob_matches_and_rejects_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("glob-app", "Glob App", "glob")]);

    let hit = assert_calc_top(&model, "glob *.rs main.rs");
    assert_eq!(hit.primary_output, "match");
    let hit_eq = assert_eq_mode_calc_top(&model, "glob *.rs main.rs");
    assert_eq!(hit_eq.primary_output, "match");

    let miss = assert_calc_top(&model, "glob *.rs main.py");
    assert_eq!(miss.primary_output, "no match");
    let miss_eq = assert_eq_mode_calc_top(&model, "glob *.rs main.py");
    assert_eq!(miss_eq.primary_output, "no match");
}

#[test]
fn omniray_v11_ieee_converts_both_directions_and_reports_class() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ieee-app", "IEEE App", "ieee")]);

    let hex_eval = assert_calc_top(&model, "ieee 0x3f800000");
    assert!(
        hex_eval.primary_output.contains('1') && hex_eval.primary_output.parse::<f32>().ok() == Some(1.0),
        "expected ieee 0x3f800000 to parse to 1.0, got {:?}", hex_eval.primary_output
    );
    assert!(
        hex_eval.subtitle.to_ascii_lowercase().contains("normal"),
        "expected 'normal' in ieee subtitle, got: {}", hex_eval.subtitle
    );
    let hex_eq = assert_eq_mode_calc_top(&model, "ieee 0x3f800000");
    assert!(
        hex_eq.primary_output.contains('1') && hex_eq.primary_output.parse::<f32>().ok() == Some(1.0),
        "expected =ieee 0x3f800000 to parse to 1.0, got {:?}", hex_eq.primary_output
    );

    let dec_eval = assert_calc_top(&model, "ieee 1.0");
    assert_eq!(dec_eval.primary_output, "0x3f800000");
    let dec_eq = assert_eq_mode_calc_top(&model, "ieee 1.0");
    assert_eq!(dec_eq.primary_output, "0x3f800000");
}

#[test]
fn omniray_v11_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("slug", "slug", "url"),
        mk_test_desktop_app("glob", "glob", "pattern"),
        mk_test_desktop_app("ieee", "ieee", "float"),
    ]);

    for bare in ["slug", "slug   ", "glob", "glob   ", "ieee", "ieee   "] {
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

    for palette_q in ["slug", "glob", "ieee"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v11_slug_strips_control_and_bidi_chars_and_rejects_empty() {
    let model = mk_test_shell_model(Vec::new());

    let dirty_q = "slug Hel\u{202E}\u{200B}\u{FEFF}lo, World!\x1b\x07 v2";
    let eval = assert_calc_top(&model, dirty_q);
    assert_eq!(eval.primary_output, "hello-world-v2");
    let eq_eval = assert_eq_mode_calc_top(&model, dirty_q);
    assert_eq!(eq_eval.primary_output, "hello-world-v2");

    for empty_q in [
        "slug \u{202E}\u{200B}\u{2066}\u{FEFF}",
        "slug \x1b\x00\x07\x1f",
        "slug \u{061C}\u{200F}\u{202A}\u{2060}\x1b",
    ] {
        let app_hits = build_omni_items(&model, OmniMode::Apps, empty_q);
        assert!(
            !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "control/Bidi-only query '{empty_q:?}' must not emit Calc: {app_hits:?}"
        );
        let eq_q = format!("={empty_q}");
        let calc_hits = build_omni_items(&model, OmniMode::Calc, &eq_q);
        assert!(
            !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "control/Bidi-only Calc query '{eq_q:?}' must not emit Calc: {calc_hits:?}"
        );
    }
}

#[test]
fn omniray_v11_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_payload = "a".repeat(OVERSIZED_LEN);

    for q in [format!("slug {big_payload}"), format!("glob *.rs {big_payload}"), format!("ieee {big_payload}")] {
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
fn omniray_v11_clipboard_and_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = ["slug Hello, World! v2", "glob *.rs main.rs", "ieee 0x3f800000"];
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
