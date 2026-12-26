//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 28 `omniray_dev`
//! v15 offline web & text utilities (`lev`, `morse`, `url`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v14.rs` to stay within file-size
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
    assert!(eval.color.is_none(), "offline v15 tool '{query}' must not emit a color swatch");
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

fn assert_if_calc_then_valid(model: &ShellModel, queries: &[&str]) {
    for &raw in queries {
        for (mode, q) in [(OmniMode::Apps, raw.to_string()), (OmniMode::Calc, format!("={raw}"))] {
            let hits = build_omni_items(model, mode, &q);
            if let Some(eval) = hits.iter().find_map(|i| match i {
                OmniItem::Calc(eval) => Some(eval),
                _ => None,
            }) {
                assert_eval_valid(&q, eval);
            }
        }
    }
}

#[test]
fn omniray_v15_lev_computes_exact_distance_and_pipe_phrases() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("lev-app", "Lev App", "lev")]);

    for (q, want_dist, want_sim_sub, want_lens) in [
        ("lev abc abc", "0", "100.0%", "3 vs 3"),
        ("lev kitten sitting", "3", "57.1%", "6 vs 7"),
        ("lev hello world | hello rust", "5", "54.5%", "11 vs 10"),
    ] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_dist, "wrong distance for '{q}'");
            assert!(
                eval.subtitle.contains(want_sim_sub) && eval.subtitle.contains(want_lens),
                "expected '{want_sim_sub}' and '{want_lens}' in subtitle for '{q}', got {:?}",
                eval.subtitle
            );
        }
    }
}

#[test]
fn omniray_v15_lev_rejects_overlong_and_malformed_args() {
    let model = mk_test_shell_model(Vec::new());
    let over_256 = "a".repeat(257);

    for bad_q in [
        format!("lev {over_256} abc"),
        format!("lev abc {over_256}"),
        format!("lev {over_256} | abc"),
        "lev solo".to_string(),
        "lev hello |".to_string(),
        "lev | hello".to_string(),
        "lev one two three".to_string(),
    ] {
        assert_no_calc_in_apps_or_eq(&model, &bad_q, "invalid lev query must not emit Calc");
    }
}

#[test]
fn omniray_v15_morse_encodes_decodes_and_round_trips_phrases() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("morse-app", "Morse App", "morse")]);

    for q in ["morse SOS", "morse enc SOS"] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, "... --- ...");
        }
    }
    for q in ["morse ... --- ...", "morse dec ... --- ..."] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, "SOS");
        }
    }

    let enc_phrase = assert_calc_top(&model, "morse enc HELLO WORLD");
    assert_eq!(enc_phrase.primary_output, ".... . .-.. .-.. --- / .-- --- .-. .-.. -..");
    let auto_dec = format!("morse {}", enc_phrase.primary_output);
    let exp_dec = format!("morse dec {}", enc_phrase.primary_output);
    for q in [auto_dec.as_str(), exp_dec.as_str()] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, "HELLO WORLD");
        }
    }
}

#[test]
fn omniray_v15_morse_strips_bidi_and_control_characters() {
    let model = mk_test_shell_model(Vec::new());

    let dirty_enc = "morse enc S\u{202E}\u{200B}\u{FEFF}O\x1b\x07S";
    for eval in [assert_calc_top(&model, dirty_enc), assert_eq_mode_calc_top(&model, dirty_enc)] {
        assert_eq!(eval.primary_output, "... --- ...");
    }

    assert_if_calc_then_valid(
        &model,
        &[
            "morse \u{202E}\u{200B}\u{2066}\u{FEFF}",
            "morse \x1b\x00\x07\x1f",
            "morse enc \u{061C}\u{200F}\u{202A}\u{2060}\x1b",
            "morse dec \u{202E}\u{200B}\x1b\x07",
        ],
    );
}

#[test]
fn omniray_v15_url_decomposes_redacts_password_and_rejects_invalid() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("url-app", "URL App", "url")]);

    let full_q = "url https://example.com:8443/a/b?x=1&y=2#frag";
    for eval in [assert_calc_top(&model, full_q), assert_eq_mode_calc_top(&model, full_q)] {
        assert_eq!(eval.primary_output, "example.com:8443");
        let sub_low = eval.subtitle.to_ascii_lowercase();
        assert!(
            sub_low.contains("https")
                && eval.subtitle.contains("/a/b")
                && eval.subtitle.contains('2')
                && eval.subtitle.contains("frag"),
            "expected scheme/path/query count/fragment in subtitle, got {:?}",
            eval.subtitle
        );
    }

    let secret_q = "url https://user:secret@example.com/private?token=1#sec";
    for eval in [assert_calc_top(&model, secret_q), assert_eq_mode_calc_top(&model, secret_q)] {
        assert_eq!(eval.primary_output, "example.com");
        assert!(
            !eval.primary_output.contains("secret") && !eval.subtitle.contains("secret"),
            "URL password leaked: primary={:?} subtitle={:?}", eval.primary_output, eval.subtitle
        );
    }

    assert_if_calc_then_valid(
        &model,
        &["url https://example.com/p\u{202E}\u{200B}\u{FEFF}\x1b\x07ath"],
    );

    for bad_q in ["url example.com", "url ://example.com", "url 123://example.com", "url https://", "url not a url"] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid url query must not emit Calc");
    }
}

#[test]
fn omniray_v15_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("lev", "lev", "distance"),
        mk_test_desktop_app("morse", "morse", "itu"),
        mk_test_desktop_app("url", "url", "uri"),
    ]);

    for bare in ["lev", "lev   ", "morse", "morse   ", "url", "url   "] {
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

    for palette_q in ["lev", "morse", "url"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v15_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_text = "a".repeat(OVERSIZED_LEN);

    for q in [
        format!("lev {big_text} b"),
        format!("morse {big_text}"),
        format!("morse enc {big_text}"),
        format!("url https://example.com/{big_text}"),
    ] {
        assert_no_calc_in_apps_or_eq(&model, &q, "oversized query must not emit Calc");
    }
}

#[test]
fn omniray_v15_clipboard_and_command_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries = [
        "lev kitten sitting",
        "lev hello world | hello rust",
        "morse SOS",
        "morse ... --- ...",
        "url https://example.com:8443/a/b?x=1&y=2#frag",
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
