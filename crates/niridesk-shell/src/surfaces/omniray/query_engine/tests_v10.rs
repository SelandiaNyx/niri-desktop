//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 23 `omniray_dev`
//! v10 offline crypto/text tools (`sha512`, `crc32`, `case`).
//!
//! Kept separate from `tests.rs`, `tests_v7.rs`, `tests_v8.rs`, and `tests_v9.rs` to stay within
//! file-size limits. Assertions check exact `primary_output` (the value copied on `Enter`) and
//! `contains(...)` on `subtitle` so minor punctuation changes remain non-brittle.

use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

const SHA512_HELLO: &str = "9b71d224bd62f3785d96d46ad3ea3d73319bfbc2890caadae2dff72519673ca7\
2323c3d99ba5c11d7c7acc6e14b8c5da0c4663475c2e5c3adef46f73bcdec043";
const CRC32_123456789: &str = "0xcbf43926";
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
    for (field, text) in [
        ("primary_output", &eval.primary_output),
        ("subtitle", &eval.subtitle),
    ] {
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
    assert!(
        eval.color.is_none(),
        "offline v10 tool '{query}' must not emit a color swatch"
    );
    assert_no_unsafe_output_chars(query, eval);
    eval.clone()
}

fn assert_eq_mode_calc_top(model: &ShellModel, query: &str, expected_primary: &str) {
    let eq_q = format!("={query}");
    assert_eq!(effective_omni_mode(OmniMode::Apps, &eq_q), OmniMode::Calc);
    let eq_hits = build_omni_items(model, OmniMode::Calc, &eq_q);
    let Some(OmniItem::Calc(eval)) = eq_hits.first() else {
        panic!("expected Calc for '{eq_q}', got {eq_hits:?}");
    };
    assert_eq!(eval.primary_output, expected_primary, "unexpected Calc-mode output for '{eq_q}'");
    assert_no_unsafe_output_chars(&eq_q, eval);
}

#[test]
fn omniray_v10_sha512_returns_known_digest_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("sha512-app", "SHA512 App", "sha512")]);

    let eval = assert_calc_top(&model, "sha512 hello");
    assert_eq!(eval.primary_output, SHA512_HELLO);
    assert_eq!(eval.primary_output.len(), 128);
    assert_eq_mode_calc_top(&model, "sha512 hello", SHA512_HELLO);
}

#[test]
fn omniray_v10_crc32_returns_ieee_checksum_in_apps_and_calc_modes() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("crc32-app", "CRC32 App", "crc32")]);

    let eval = assert_calc_top(&model, "crc32 123456789");
    assert_eq!(eval.primary_output, CRC32_123456789);
    assert_eq_mode_calc_top(&model, "crc32 123456789", CRC32_123456789);
}

#[test]
fn omniray_v10_case_converts_acronyms_and_lists_all_variants() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("case-app", "Case App", "case")]);

    let eval = assert_calc_top(&model, "case HTTPServerError");
    assert_eq!(eval.primary_output, "http_server_error");
    let display = format!("{} {}", eval.primary_output, eval.subtitle);
    for expected in [
        "http-server-error",
        "httpServerError",
        "HttpServerError",
        "HTTP_SERVER_ERROR",
    ] {
        assert!(
            display.contains(expected),
            "expected '{expected}' in case output, got: {display}"
        );
    }
    assert_eq_mode_calc_top(&model, "case HTTPServerError", "http_server_error");
}

#[test]
fn omniray_v10_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("sha512", "sha512", "hash"),
        mk_test_desktop_app("crc32", "crc32", "checksum"),
        mk_test_desktop_app("case", "case", "text"),
    ]);

    for bare in ["sha512", "sha512   ", "crc32", "crc32   ", "case", "case   "] {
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

    for palette_q in ["sha512", "crc32", "case"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v10_case_strips_control_and_bidi_chars_and_rejects_empty() {
    let model = mk_test_shell_model(Vec::new());

    let dirty_q = "case HTTP\u{202E}\u{200B}\u{FEFF}Server\x1b\x07Error";
    let eval = assert_calc_top(&model, dirty_q);
    assert_eq!(eval.primary_output, "http_server_error");
    assert_eq_mode_calc_top(&model, dirty_q, "http_server_error");

    for empty_q in [
        "case \u{202E}\u{200B}\u{2066}\u{FEFF}",
        "case \x1b\x00\x07\x1f",
        "case \u{061C}\u{200F}\u{202A}\u{2060}\x1b",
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
fn omniray_v10_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_payload = "a".repeat(OVERSIZED_LEN);

    for cmd in ["sha512", "crc32", "case"] {
        let q = format!("{cmd} {big_payload}");
        let app_hits = build_omni_items(&model, OmniMode::Apps, &q);
        assert!(
            !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "oversized '{cmd}' query must not emit Calc"
        );
        let eq_q = format!("={q}");
        let calc_hits = build_omni_items(&model, OmniMode::Calc, &eq_q);
        assert!(
            !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "oversized Calc '{cmd}' query must not emit Calc"
        );
    }
}

#[test]
fn omniray_v10_clipboard_and_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = ["sha512 hello", "crc32 123456789", "case HTTPServerError"];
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
