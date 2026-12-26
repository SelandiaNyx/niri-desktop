//! End-to-end Omni-Ray query, bare-word anti-hijack, and safety tests for Wave 27 `omniray_dev`
//! v14 offline math & security utilities (`gcd`, `prime`, `entropy`).
//!
//! Kept separate from `tests.rs` and `tests_v7.rs`..`tests_v13.rs` to stay within file-size
//! limits. Assertions verify exact `primary_output` values (or finite numeric `" bits"` parsing
//! for `entropy`) and targeted `contains(...)` checks on `subtitle` so minor formatting tweaks
//! remain non-brittle.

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

fn assert_eval_valid(query: &str, eval: &OmniEvalResult) {
    assert!(!eval.primary_output.is_empty(), "primary_output empty for '{query}'");
    assert!(!eval.subtitle.is_empty(), "subtitle empty for '{query}'");
    assert!(eval.color.is_none(), "offline v14 tool '{query}' must not emit a color swatch");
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

fn parse_entropy_bits(query: &str, output: &str) -> f64 {
    let Some(num_str) = output.strip_suffix(" bits") else {
        panic!("expected entropy output ending in ' bits' for '{query}', got {output:?}");
    };
    let Ok(bits) = num_str.parse::<f64>() else {
        panic!("expected numeric entropy prefix for '{query}', got {output:?}");
    };
    assert!(bits.is_finite() && bits >= 0.0, "non-finite/negative entropy for '{query}': {bits}");
    bits
}

#[test]
fn omniray_v14_gcd_computes_pairs_multi_args_and_lcm_overflow() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("gcd-app", "GCD App", "gcd")]);

    for (q, want_gcd, want_lcm) in [("gcd 48 18", "6", "144"), ("gcd 12 18 24", "6", "72")] {
        for eval in [assert_calc_top(&model, q), assert_eq_mode_calc_top(&model, q)] {
            assert_eq!(eval.primary_output, want_gcd);
            let want_hdr = format!("GCD {want_gcd}");
            assert!(
                eval.subtitle.contains(&want_hdr) && eval.subtitle.contains(want_lcm),
                "expected '{want_hdr}' and LCM {want_lcm} in subtitle, got {:?}",
                eval.subtitle
            );
        }
    }

    // Three consecutive near-u64::MAX integers are pairwise coprime and overflow u128 LCM.
    let overflow_q = "gcd 18446744073709551615 18446744073709551614 18446744073709551613";
    for eval in [assert_calc_top(&model, overflow_q), assert_eq_mode_calc_top(&model, overflow_q)] {
        assert_eq!(eval.primary_output, "1");
        assert!(
            eval.subtitle.to_ascii_lowercase().contains("overflow"),
            "expected LCM overflow marker in subtitle, got {:?}",
            eval.subtitle
        );
    }
}

#[test]
fn omniray_v14_gcd_rejects_zero_bad_arity_and_invalid_tokens() {
    let model = mk_test_shell_model(Vec::new());

    for bad_q in [
        "gcd 0 12",
        "gcd 12 0",
        "gcd 42",
        "gcd 2 3 4 5 6 7 8 9 10",
        "gcd 12 abc",
        "gcd -6 12",
        "gcd 18446744073709551616 2",
    ] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "invalid gcd query must not emit Calc");
    }
}

#[test]
fn omniray_v14_prime_checks_primality_factorization_and_boundaries() {
    let model = mk_test_shell_model(vec![mk_test_desktop_app("prime-app", "Prime App", "prime")]);

    for (q, expected) in [("prime 2", "prime"), ("prime 104729", "prime"), ("prime 60", "2^2 * 3 * 5")]
    {
        assert_eq!(assert_calc_top(&model, q).primary_output, expected);
        assert_eq!(assert_eq_mode_calc_top(&model, q).primary_output, expected);
    }

    for bad_q in ["prime 0", "prime 1", "prime 1000000000001", "prime -7", "prime abc"] {
        assert_no_calc_in_apps_or_eq(&model, bad_q, "out-of-range/invalid prime query rejected");
    }
}

#[test]
fn omniray_v14_entropy_reports_uniform_and_passphrase_bits_safely() {
    let model =
        mk_test_shell_model(vec![mk_test_desktop_app("entropy-app", "Entropy App", "entropy")]);

    assert_eq!(assert_calc_top(&model, "entropy aaaaa").primary_output, "0.0 bits");
    assert_eq!(assert_eq_mode_calc_top(&model, "entropy aaaaa").primary_output, "0.0 bits");

    let pass_q = "entropy Correct-Horse-99!";
    for eval in [assert_calc_top(&model, pass_q), assert_eq_mode_calc_top(&model, pass_q)] {
        let bits = parse_entropy_bits(pass_q, &eval.primary_output);
        assert!(bits > 40.0, "expected strong passphrase entropy > 40 bits, got {bits}");
    }

    let dirty_q = "entropy ab\u{202E}\u{200B}\u{FEFF}\x1b\x07cd";
    for eval in [assert_calc_top(&model, dirty_q), assert_eq_mode_calc_top(&model, dirty_q)] {
        let _ = parse_entropy_bits(dirty_q, &eval.primary_output);
    }

    // Whether Bidi/control-only inputs are rejected or scored without echoing raw chars,
    // zero unsafe chars may leak into primary_output or subtitle.
    for only_unsafe_q in [
        "entropy \u{202E}\u{200B}\u{2066}\u{FEFF}",
        "entropy \x1b\x00\x07\x1f",
        "entropy \u{061C}\u{200F}\u{202A}\u{2060}\x1b",
    ] {
        for (mode, q) in [
            (OmniMode::Apps, only_unsafe_q.to_string()),
            (OmniMode::Calc, format!("={only_unsafe_q}")),
        ] {
            let hits = build_omni_items(&model, mode, &q);
            if let Some(eval) = hits.iter().find_map(|i| match i {
                OmniItem::Calc(eval) => Some(eval),
                _ => None,
            }) {
                let _ = parse_entropy_bits(&q, &eval.primary_output);
                assert_eval_valid(&q, eval);
            }
        }
    }
}

#[test]
fn omniray_v14_bare_keywords_never_hijack_app_or_palette_search() {
    let model = mk_test_shell_model(vec![
        mk_test_desktop_app("gcd", "gcd", "lcm"),
        mk_test_desktop_app("prime", "prime", "factor"),
        mk_test_desktop_app("entropy", "entropy", "shannon"),
    ]);

    for bare in ["gcd", "gcd   ", "prime", "prime   ", "entropy", "entropy   "] {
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

    for palette_q in ["gcd", "prime", "entropy"] {
        let cmd_hits = query_command_palette_only(palette_q);
        assert!(
            !cmd_hits.iter().any(|i| matches!(i, OmniItem::Calc(_))),
            "command palette query '{palette_q}' must never emit Calc item"
        );
    }
}

#[test]
fn omniray_v14_rejects_oversized_inputs() {
    let model = mk_test_shell_model(Vec::new());
    let big_digits = "1".repeat(OVERSIZED_LEN);
    let big_text = "a".repeat(OVERSIZED_LEN);

    for q in [
        format!("gcd {big_digits} 2"),
        format!("prime {big_digits}"),
        format!("entropy {big_text}"),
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
fn omniray_v14_clipboard_and_prefix_modes_stay_isolated() {
    let model = mk_test_shell_model(Vec::new());
    let queries =
        ["gcd 48 18", "gcd 12 18 24", "prime 104729", "prime 60", "entropy Correct-Horse-99!"];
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
