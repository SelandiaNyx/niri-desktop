//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 21 `omniray_dev`
//! v8 offline network/crypto/HTML tools (`mac`, `jwt`, `html`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs` so each test module stays within size limits.

use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

const SAMPLE_JWT: &str = "jwt eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwiZXhwIjoxNzAwMDAwMDAwfQ.sig";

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
    assert!(eval.color.is_none(), "offline v8 tool '{query}' must not emit a color swatch");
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
fn omniray_v8_mac_normalizes_formats_and_derives_eui64() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("mac-app", "MAC App", "mac")]);

    let colon = assert_calc_top(&model, "mac 00:1a:2b:3c:4d:5e").to_ascii_lowercase();
    assert!(colon.contains("00:1a:2b:3c:4d:5e") && colon.contains("fe80::21a:2bff:fe3c:4d5e") && colon.contains("unicast"), "unexpected MAC colon output: {colon}");

    let cisco = assert_calc_top(&model, "mac aabb.ccdd.eeff").to_ascii_lowercase();
    assert!(cisco.contains("aa:bb:cc:dd:ee:ff") && cisco.contains("fe80::a8bb:ccff:fedd:eeff") && cisco.contains("unicast"), "unexpected Cisco MAC output: {cisco}");

    let bcast = assert_calc_top(&model, "mac ff:ff:ff:ff:ff:ff").to_ascii_lowercase();
    assert!(bcast.contains("ff:ff:ff:ff:ff:ff") && bcast.contains("broadcast"), "unexpected broadcast MAC output: {bcast}");

    assert_eq_mode_calc_top(&model, "mac 00:1a:2b:3c:4d:5e");
}

#[test]
fn omniray_v8_jwt_decodes_offline_and_always_marks_unverified() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("jwt-app", "JWT App", "jwt")]);

    let combined_lower = assert_calc_top(&model, SAMPLE_JWT).to_ascii_lowercase();
    assert!(
        combined_lower.contains("hs256")
            && combined_lower.contains("1234567890")
            && combined_lower.contains("2023-11-14"),
        "expected header/claims/exp UTC date in JWT output, got: {combined_lower}"
    );
    assert!(
        combined_lower.contains("unverified"),
        "JWT output must explicitly state signature is unverified, got: {combined_lower}"
    );
    let without_unverified = combined_lower.replace("unverified", "");
    assert!(
        !without_unverified.contains("verified"),
        "JWT output must never claim signature is verified, got: {combined_lower}"
    );

    assert_eq_mode_calc_top(&model, SAMPLE_JWT);
}

#[test]
fn omniray_v8_html_encodes_and_decodes_entities_safely() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("html-app", "HTML App", "html")]);

    let encoded = assert_calc_top(&model, "html enc <a href=\"x\">");
    assert!(
        encoded.contains("&lt;a href=&quot;x&quot;&gt;"),
        "expected escaped HTML entities, got: {encoded}"
    );

    let decoded = assert_calc_top(&model, "html dec &lt;div&gt;&amp;&#x41;");
    assert!(
        decoded.contains("<div>&A"),
        "expected decoded HTML entities, got: {decoded}"
    );

    assert_eq_mode_calc_top(&model, "html enc <a href=\"x\">");
    assert_eq_mode_calc_top(&model, "html dec &lt;div&gt;&amp;&#x41;");
}

#[test]
fn omniray_v8_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("mac", "mac", "network"),
        mk_test_desktop_app("jwt", "jwt", "token"),
        mk_test_desktop_app("html", "html", "markup"),
    ]);

    for bare in ["mac", "mac   ", "jwt", "jwt   ", "html", "html   "] {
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

    for palette_q in ["mac", "jwt", "html"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v8_blocks_unsafe_html_entities_and_rejects_invalid_inputs() {
    let model = mk_test_shell_model(Vec::new());

    for (mode, q) in [
        (OmniMode::Apps, "html dec &#x1b;&#x202e;"),
        (OmniMode::Calc, "=html dec &#x1b;&#x202e;"),
    ] {
        let hits = build_omni_items(&model, mode, q);
        for item in &hits {
            if let OmniItem::Calc(eval) = item {
                assert_no_unsafe_output_chars(q, eval);
            }
        }
    }

    for bad_q in ["mac not-a-mac", "jwt bad.token", "html missing-subcmd"] {
        let app_hits = build_omni_items(&model, OmniMode::Apps, bad_q);
        assert!(
            !app_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "invalid query '{bad_q}' must not emit Calc item: {app_hits:?}"
        );
        let eq_q = format!("={bad_q}");
        let calc_hits = build_omni_items(&model, OmniMode::Calc, &eq_q);
        assert!(
            !calc_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "invalid Calc-mode query '{eq_q}' must not emit Calc item: {calc_hits:?}"
        );
    }
}

#[test]
fn omniray_v8_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "mac 00:1a:2b:3c:4d:5e",
        "mac aabb.ccdd.eeff",
        SAMPLE_JWT,
        "html enc <a href=\"x\">",
        "html dec &lt;div&gt;&amp;&#x41;",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode must ignore Omni-Ray v8 query '{q}'"
        );
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette prefix must not emit Calc item for '{cmd_q}'"
        );
    }
}
