//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 25 `omniray_dev`
//! v12 offline text & duration utilities (`wc`, `rot13`, `dur`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v11.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values (or `contains(...)` on `wc`
//! `primary_output` and `subtitle`) so punctuation tweaks remain non-brittle.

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
    assert!(eval.color.is_none(), "offline v12 tool '{query}' must not emit a color swatch");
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
    assert!(eval.color.is_none(), "offline v12 Calc query '{eq_q}' must not emit a color swatch");
    assert_no_unsafe_output_chars(&eq_q, eval);
    eval.clone()
}

#[test]
fn omniray_v12_wc_reports_counts_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("wc-app", "WC App", "wc")]);

    for eval in [
        assert_calc_top(&model, "wc hello world"),
        assert_eq_mode_calc_top(&model, "wc hello world"),
    ] {
        for expected in ["11 chars", "11 B", "2 words"] {
            assert!(
                eval.primary_output.contains(expected),
                "expected {expected:?} in wc primary_output, got {:?}",
                eval.primary_output
            );
        }
        for expected in ["ASCII", "non-ASCII", "UTF-16", "11"] {
            assert!(
                eval.subtitle.contains(expected),
                "expected {expected:?} in wc subtitle, got {:?}",
                eval.subtitle
            );
        }
    }
}

#[test]
fn omniray_v12_rot13_transforms_ascii_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("rot13-app", "ROT13 App", "rot13")]);

    let eval = assert_calc_top(&model, "rot13 Hello, World!");
    assert_eq!(eval.primary_output, "Uryyb, Jbeyq!");
    let eq_eval = assert_eq_mode_calc_top(&model, "rot13 Hello, World!");
    assert_eq!(eq_eval.primary_output, "Uryyb, Jbeyq!");
}

#[test]
fn omniray_v12_dur_converts_both_directions_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("dur-app", "Dur App", "dur")]);

    let secs_eval = assert_calc_top(&model, "dur 3661");
    assert_eq!(secs_eval.primary_output, "1h 1m 1s");
    let secs_eq = assert_eq_mode_calc_top(&model, "dur 3661");
    assert_eq!(secs_eq.primary_output, "1h 1m 1s");

    let human_eval = assert_calc_top(&model, "dur 1d 2h 30m");
    assert_eq!(human_eval.primary_output, "95400s");
    let human_eq = assert_eq_mode_calc_top(&model, "dur 1d 2h 30m");
    assert_eq!(human_eq.primary_output, "95400s");
}

#[test]
fn omniray_v12_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("wc", "wc", "count"),
        mk_test_desktop_app("rot13", "rot13", "cipher"),
        mk_test_desktop_app("dur", "dur", "duration"),
    ]);

    for bare in ["wc", "wc   ", "rot13", "rot13   ", "dur", "dur   "] {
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

    for palette_q in ["wc", "rot13", "dur"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v12_rot13_strips_control_and_bidi_chars_and_rejects_empty() {
    let model = mk_test_shell_model(Vec::new());

    let dirty_q = "rot13 Hel\u{202E}\u{200B}\u{FEFF}lo, Wor\x1b\x07ld!";
    let eval = assert_calc_top(&model, dirty_q);
    assert_eq!(eval.primary_output, "Uryyb, Jbeyq!");
    let eq_eval = assert_eq_mode_calc_top(&model, dirty_q);
    assert_eq!(eq_eval.primary_output, "Uryyb, Jbeyq!");

    for empty_q in [
        "rot13 \u{202E}\u{200B}\u{2066}\u{FEFF}",
        "rot13 \x1b\x00\x07\x1f",
        "rot13 \u{061C}\u{200F}\u{202A}\u{2060}\x1b",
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
fn omniray_v12_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_payload = "a".repeat(OVERSIZED_LEN);

    for q in [
        format!("wc {big_payload}"),
        format!("rot13 {big_payload}"),
        format!("dur {big_payload}"),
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
fn omniray_v12_clipboard_and_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = ["wc hello world", "rot13 Hello, World!", "dur 3661", "dur 1d 2h 30m"];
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
