//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 19 `omniray_dev`
//! v7 offline reference tools (`mime`, `ascii`, `semver`).
//!
//! Kept separate from `tests.rs` so both test modules remain well within repository size limits.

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
    let store = StateStore::open_in_memory().expect("in-memory store");
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = apps;
    model
}

fn assert_no_raw_ascii_control(query: &str, eval: &OmniEvalResult) {
    assert!(
        !eval.primary_output.chars().any(|c| c.is_ascii_control()),
        "primary_output for '{query}' leaked raw ASCII control char: {:?}",
        eval.primary_output
    );
    assert!(
        !eval.subtitle.chars().any(|c| c.is_ascii_control()),
        "subtitle for '{query}' leaked raw ASCII control char: {:?}",
        eval.subtitle
    );
}

fn assert_calc_top(model: &ShellModel, query: &str) -> String {
    let hits = build_omni_items(model, OmniMode::Apps, query);
    let Some(OmniItem::Calc(eval)) = hits.first() else {
        panic!("expected top-ranked Calc item for '{query}', got {hits:?}");
    };
    assert!(
        !eval.primary_output.is_empty(),
        "primary_output must not be empty for '{query}'"
    );
    assert!(
        !eval.subtitle.is_empty(),
        "subtitle must not be empty for '{query}'"
    );
    assert!(
        eval.color.is_none(),
        "dev reference tool '{query}' must not emit a color swatch"
    );
    assert_no_raw_ascii_control(query, eval);
    format!("{} {}", eval.primary_output, eval.subtitle)
}

#[test]
fn omniray_v7_mime_looks_up_extension_and_type_bidirectionally() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("mime-app", "MIME App", "mime")]);

    let png_combined = assert_calc_top(&model, "mime png").to_ascii_lowercase();
    assert!(
        png_combined.contains("image/png"),
        "expected image/png for 'mime png', got: {png_combined}"
    );

    let json_combined = assert_calc_top(&model, "mime application/json").to_ascii_lowercase();
    assert!(
        json_combined.contains("json"),
        "expected json extension for 'mime application/json', got: {json_combined}"
    );

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=mime png"),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=mime png");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v7_ascii_inspects_decimal_hex_and_mnemonic() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("ascii-app", "ASCII App", "ascii")]);

    let a_upper = assert_calc_top(&model, "ascii 65").to_ascii_uppercase();
    assert!(
        a_upper.contains("65") && a_upper.contains("41") && a_upper.contains('A'),
        "expected decimal 65, hex 41, and printable A for 'ascii 65', got: {a_upper}"
    );

    for esc_q in ["ascii 0x1b", "ascii esc"] {
        let esc_upper = assert_calc_top(&model, esc_q).to_ascii_uppercase();
        assert!(
            esc_upper.contains("ESC") && esc_upper.contains("27") && esc_upper.contains("1B"),
            "expected ESC / 27 / 1B for '{esc_q}', got: {esc_upper}"
        );
    }

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=ascii 65"),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=ascii 65");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v7_semver_compares_prerelease_build_and_release() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app(
        "semver-app",
        "SemVer App",
        "semver",
    )]);

    let pre = assert_calc_top(&model, "semver 1.0.0-alpha 1.0.0-alpha.1");
    assert!(
        pre.contains('<'),
        "expected '1.0.0-alpha < 1.0.0-alpha.1', got: {pre}"
    );

    let build = assert_calc_top(&model, "semver 1.0.0+build1 1.0.0+build2");
    assert!(
        build.contains('='),
        "expected build metadata equality for '1.0.0+build1' vs '1.0.0+build2', got: {build}"
    );

    let rel = assert_calc_top(&model, "semver 2.1.0 2.0.9");
    assert!(rel.contains('>'), "expected '2.1.0 > 2.0.9', got: {rel}");

    assert_eq!(
        effective_omni_mode(OmniMode::Apps, "=semver 2.1.0 2.0.9"),
        OmniMode::Calc
    );
    let eq_hits = build_omni_items(&model, OmniMode::Calc, "=semver 2.1.0 2.0.9");
    assert!(matches!(eq_hits.first(), Some(OmniItem::Calc(_))));
}

#[test]
fn omniray_v7_bare_keywords_never_hijack_app_or_studio_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("mime", "mime", "types"),
        mk_test_desktop_app("ascii", "ascii", "encoding"),
        mk_test_desktop_app("semver", "semver", "version"),
    ]);

    for bare in ["mime", "mime   ", "ascii", "ascii   ", "semver", "semver   "] {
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

    for palette_q in ["mime", "ascii", "semver"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v7_control_chars_never_leak_and_invalid_queries_return_no_calc() {
    let model = mk_test_shell_model(Vec::new());

    for ctrl_q in ["ascii \x1b", "ascii \x07", "ascii \x7f"] {
        let hits = build_omni_items(&model, OmniMode::Apps, ctrl_q);
        for item in &hits {
            if let OmniItem::Calc(eval) = item {
                assert_no_raw_ascii_control(ctrl_q, eval);
                if ctrl_q == "ascii \x1b" {
                    let combined =
                        format!("{} {}", eval.primary_output, eval.subtitle).to_ascii_uppercase();
                    assert!(
                        combined.contains("ESC"),
                        "expected safe ESC mnemonic for raw ESC input, got: {combined}"
                    );
                }
            }
        }
    }

    for bad_q in ["semver bad 1.0.0", "mime definitely-not-a-mime"] {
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
fn omniray_v7_clipboard_and_command_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "mime png",
        "mime application/json",
        "ascii 65",
        "ascii 0x1b",
        "ascii esc",
        "semver 1.0.0-alpha 1.0.0-alpha.1",
        "semver 1.0.0+build1 1.0.0+build2",
        "semver 2.1.0 2.0.9",
    ];
    for q in queries {
        let clip_hits = build_omni_items(&model, OmniMode::Clipboard, q);
        assert!(
            !clip_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "clipboard mode must ignore Omni-Ray v7 query '{q}'"
        );
        let cmd_q = format!(">{q}");
        let cmd_hits = build_omni_items(&model, OmniMode::Apps, &cmd_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette prefix must not emit Calc item for '{cmd_q}'"
        );
    }
}
