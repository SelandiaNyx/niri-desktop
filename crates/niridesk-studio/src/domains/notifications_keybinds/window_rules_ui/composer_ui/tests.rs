//! Unit tests for `window_rules_ui::composer_ui` display sanitization, non-finite ratio guards,
//! regex/template helpers, and single-language badge formatting (no GTK display required).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, validate_custom_window_rule,
    validate_window_rule_regex,
};

use super::super::templates_helpers::{
    WINDOW_RULE_TEMPLATES, escape_exact_regex_anchor, format_live_windows_badge,
    format_opacity_badge, format_picked_window_status, format_rules_badge,
    format_template_applied_status, format_width_badge, format_workspace_badge,
    resolve_window_rule_name, round_rule_ratio,
};
use super::weak_handles::{
    DEFAULT_OPACITY_RATIO, DEFAULT_WIDTH_RATIO, STATUS_DISPLAY_MAX_CHARS,
    sanitize_composer_display_text, sanitize_ratio_for_ui,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn sample_rule(id: &str, enabled: bool) -> CustomWindowRule {
    CustomWindowRule {
        id: id.to_string(),
        name: format!("Rule {id}"),
        app_id_regex: "^firefox$".to_string(),
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        opacity: None,
        block_out_from_screencast: false,
        default_column_width_proportion: None,
        open_on_workspace: None,
        enabled,
    }
}

#[test]
fn composer_display_text_collapses_ws_before_control_strips_bidi_and_trims_ellipsis() {
    let dirty = "  Alpha\u{202E}\u{0000}\r\n\tBeta\u{2066}   Gamma\u{061C}\u{200F}  ";
    assert_eq!(sanitize_composer_display_text(dirty, 64), "Alpha Beta Gamma");

    // Truncation right across a word boundary drops trailing space before `'…'`.
    assert_eq!(sanitize_composer_display_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_composer_display_text("ab cd", 3), "ab…");
    assert_eq!(sanitize_composer_display_text("abc", 3), "abc");
    assert_eq!(sanitize_composer_display_text("   \r\n\t  ", 12), "");
    assert_eq!(sanitize_composer_display_text("text", 0), "");
}

#[test]
fn composer_ratio_sanitizer_clamps_non_finite_and_preserves_precision() {
    let op_nan = sanitize_ratio_for_ui(f64::NAN, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
    assert!((op_nan - MIN_WINDOW_RULE_OPACITY).abs() < 1e-6);

    let op_inf = sanitize_ratio_for_ui(
        f64::INFINITY,
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
    );
    assert!((op_inf - MIN_WINDOW_RULE_OPACITY).abs() < 1e-6);

    let op_neg_inf = sanitize_ratio_for_ui(
        f64::NEG_INFINITY,
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
    );
    assert!((op_neg_inf - MIN_WINDOW_RULE_OPACITY).abs() < 1e-6);

    let exact = sanitize_ratio_for_ui(0.87, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
    assert!((exact - 0.87).abs() < 1e-6);

    let over = sanitize_ratio_for_ui(
        2.5,
        MIN_WINDOW_RULE_COLUMN_PROPORTION,
        MAX_WINDOW_RULE_COLUMN_PROPORTION,
    );
    assert!((over - MAX_WINDOW_RULE_COLUMN_PROPORTION).abs() < 1e-6);

    let bad_bounds = sanitize_ratio_for_ui(f64::NAN, f32::NAN, f32::INFINITY);
    assert!(bad_bounds.is_finite());
    assert!((bad_bounds - 0.0).abs() < 1e-6);
}

#[test]
fn composer_display_text_strips_all_17_bidi_and_handles_c0_c1_controls() {
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_composer_display_text(&format!("a{ch}b"), 16), "ab");
        assert_eq!(sanitize_composer_display_text(&ch.to_string(), 16), "");
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "x y"
        } else {
            "xy"
        };
        assert_eq!(sanitize_composer_display_text(&format!("x{ch}y"), 16), expected);
    }
    assert_eq!(count, 65);

    assert_eq!(
        sanitize_composer_display_text("\u{00A0}one\u{2003}\u{2028}two\u{2029}\u{3000}three\u{00A0}", 32),
        "one two three"
    );
}

#[test]
fn composer_display_text_enforces_status_max_chars_and_multibyte_boundaries() {
    let exact_max = "s".repeat(STATUS_DISPLAY_MAX_CHARS);
    assert_eq!(
        sanitize_composer_display_text(&exact_max, STATUS_DISPLAY_MAX_CHARS),
        exact_max
    );

    let over_max = "s".repeat(STATUS_DISPLAY_MAX_CHARS + 1);
    let trunc = sanitize_composer_display_text(&over_max, STATUS_DISPLAY_MAX_CHARS);
    assert_eq!(trunc.chars().count(), STATUS_DISPLAY_MAX_CHARS);
    assert!(trunc.ends_with('…'));

    let cjk_exact = "规".repeat(STATUS_DISPLAY_MAX_CHARS);
    assert_eq!(
        sanitize_composer_display_text(&cjk_exact, STATUS_DISPLAY_MAX_CHARS),
        cjk_exact
    );
    let cjk_over = "规".repeat(STATUS_DISPLAY_MAX_CHARS + 5);
    let cjk_trunc = sanitize_composer_display_text(&cjk_over, STATUS_DISPLAY_MAX_CHARS);
    assert_eq!(cjk_trunc.chars().count(), STATUS_DISPLAY_MAX_CHARS);
    assert!(cjk_trunc.ends_with('…'));

    // `max_chars == 1` boundaries and 4-byte UTF-8 scalars.
    assert_eq!(sanitize_composer_display_text("🪟", 1), "🪟");
    assert_eq!(sanitize_composer_display_text("🪟 ", 1), "🪟");
    assert_eq!(sanitize_composer_display_text("🪟\u{200B}", 1), "🪟");
    assert_eq!(sanitize_composer_display_text("🪟a", 1), "…");
    assert_eq!(sanitize_composer_display_text("🪟规a", 2), "🪟…");
    assert_eq!(sanitize_composer_display_text("word   next", 7), "word n…");
    assert_eq!(sanitize_composer_display_text("word   next", 6), "word…");
    assert_eq!(sanitize_composer_display_text("word   next", 5), "word…");
}

#[test]
fn composer_display_text_preserves_template_status_and_neutralizes_hostile_picked_app_id() {
    for loc in UiLocale::ALL {
        for tpl in WINDOW_RULE_TEMPLATES {
            let raw = format_template_applied_status(tpl, loc);
            let sanitized = sanitize_composer_display_text(&raw, STATUS_DISPLAY_MAX_CHARS);
            assert_eq!(sanitized, raw, "template status altered for {}", tpl.id);
            assert!(raw.chars().count() < STATUS_DISPLAY_MAX_CHARS);
            assert_eq!(validate_single_language_copy(loc, &sanitized), Ok(()));
        }

        let hostile_app_id = format!("\u{202E}evil\r\n\x1bapp_{}", "x".repeat(300));
        let picked = sanitize_composer_display_text(
            &format_picked_window_status(&hostile_app_id, loc),
            STATUS_DISPLAY_MAX_CHARS,
        );
        assert!(picked.chars().count() <= STATUS_DISPLAY_MAX_CHARS);
        assert!(picked.ends_with('…'));
        assert!(!picked.chars().any(char::is_control));
        assert!(!picked.chars().any(|c| ALL_17_BIDI.contains(&c)));
    }
}

#[test]
fn composer_ratio_defaults_and_full_slider_step_sweep_are_exact_and_monotonic() {
    assert!((DEFAULT_OPACITY_RATIO - 0.90).abs() < 1e-9);
    assert!((DEFAULT_WIDTH_RATIO - 0.50).abs() < 1e-9);

    let def_op = sanitize_ratio_for_ui(
        DEFAULT_OPACITY_RATIO,
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
    );
    let def_w = sanitize_ratio_for_ui(
        DEFAULT_WIDTH_RATIO,
        MIN_WINDOW_RULE_COLUMN_PROPORTION,
        MAX_WINDOW_RULE_COLUMN_PROPORTION,
    );
    assert_eq!(format!("{def_op:.2}"), "0.90");
    assert_eq!(format!("{def_w:.2}"), "0.50");

    let mut prev_op = 0.0_f32;
    let mut prev_w = 0.0_f32;
    for pct in 20_u32..=100_u32 {
        let raw = f64::from(pct) / 100.0;
        let op = sanitize_ratio_for_ui(raw, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        let w = sanitize_ratio_for_ui(
            raw,
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        );
        assert!(op >= prev_op && w >= prev_w);
        assert_eq!(format!("{op:.2}"), format!("{raw:.2}"));
        assert_eq!(format!("{w:.2}"), format!("{raw:.2}"));
        assert!(format_opacity_badge(op, UiLocale::EnUs).contains(&format!("{pct}%")));
        assert!(format_width_badge(w, UiLocale::ZhCn).contains(&format!("{pct}%")));
        prev_op = op;
        prev_w = w;
    }
}

#[test]
fn composer_ratio_sanitizer_rounding_and_endpoint_clamping() {
    let cases = [
        (0.874, 0.87_f32),
        (0.875, 0.88_f32),
        (0.876, 0.88_f32),
        (0.194, 0.20_f32),
        (0.196, 0.20_f32),
        (0.994, 0.99_f32),
        (0.996, 1.00_f32),
        (1.004, 1.00_f32),
        (0.20, MIN_WINDOW_RULE_OPACITY),
        (1.00, MAX_WINDOW_RULE_OPACITY),
        (-0.0, MIN_WINDOW_RULE_OPACITY),
        (-0.5, MIN_WINDOW_RULE_OPACITY),
        (f64::MIN_POSITIVE, MIN_WINDOW_RULE_OPACITY),
        (-f64::MIN_POSITIVE, MIN_WINDOW_RULE_OPACITY),
        (f64::MAX, MAX_WINDOW_RULE_OPACITY),
        (f64::MIN, MIN_WINDOW_RULE_OPACITY),
    ];
    for (raw, expected) in cases {
        let got = sanitize_ratio_for_ui(raw, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        assert!(got.is_finite());
        assert!(
            (got - expected).abs() < 1e-6,
            "raw={raw} got={got} expected={expected}"
        );
    }
}

#[test]
fn composer_ratio_sanitizer_handles_pathological_bounds_without_non_finite_output() {
    let cases = [
        (0.5, f32::NAN, f32::NAN, 0.5_f32),
        (f64::NAN, f32::NAN, f32::NAN, 0.0_f32),
        (0.5, 0.8, 0.4, 0.8_f32),
        (5.0, 2.0, 1.0, 2.0_f32),
        (0.5, -2.0, -5.0, 0.5_f32),
        (0.5, f32::NEG_INFINITY, f32::INFINITY, 0.5_f32),
        (f64::INFINITY, 0.3, 0.9, 0.3_f32),
        (0.5, 0.6, 0.6, 0.6_f32),
    ];
    for (raw, min, max, expected) in cases {
        let got = sanitize_ratio_for_ui(raw, min, max);
        assert!(got.is_finite(), "non-finite output for ({raw}, {min}, {max})");
        assert!(
            (got - expected).abs() < 1e-6,
            "({raw}, {min}, {max}) -> {got}, expected {expected}"
        );
    }
}

#[test]
fn composer_badges_handle_non_finite_and_out_of_range_ratios_single_language() {
    let cases = [
        (f32::NAN, "20%"),
        (f32::INFINITY, "20%"),
        (f32::NEG_INFINITY, "20%"),
        (-1.0, "20%"),
        (0.0, "20%"),
        (0.2, "20%"),
        (0.87, "87%"),
        (1.0, "100%"),
        (2.5, "100%"),
    ];
    for loc in UiLocale::ALL {
        for (val, expected_pct) in cases {
            let op_badge = format_opacity_badge(val, loc);
            let w_badge = format_width_badge(val, loc);
            assert!(op_badge.contains(expected_pct), "{op_badge:?} missing {expected_pct}");
            assert!(w_badge.contains(expected_pct), "{w_badge:?} missing {expected_pct}");
            assert_eq!(validate_single_language_copy(loc, &op_badge), Ok(()));
            assert_eq!(validate_single_language_copy(loc, &w_badge), Ok(()));
        }
    }
}

#[test]
fn composer_rules_badge_tracks_mixed_enabled_and_disabled_counts() {
    let zero: Vec<CustomWindowRule> = Vec::new();
    let none_active = vec![sample_rule("1", false), sample_rule("2", false), sample_rule("3", false)];
    let mixed = vec![sample_rule("1", true), sample_rule("2", false), sample_rule("3", true)];
    let all_active = vec![sample_rule("1", true), sample_rule("2", true), sample_rule("3", true)];

    for (rules, expected) in [
        (&zero, "0 / 0"),
        (&none_active, "0 / 3"),
        (&mixed, "2 / 3"),
        (&all_active, "3 / 3"),
    ] {
        for loc in UiLocale::ALL {
            let badge = format_rules_badge(rules, loc);
            assert!(badge.contains(expected), "{badge:?} missing {expected}");
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
    }
}

#[test]
fn composer_workspace_and_live_windows_badges_stay_single_language() {
    for loc in UiLocale::ALL {
        for ws in ["1", "2"] {
            let ws_badge = format_workspace_badge(ws, loc);
            assert!(ws_badge.contains(ws));
            assert_eq!(validate_single_language_copy(loc, &ws_badge), Ok(()));
        }
        for count in [0_usize, 1, 42, 999] {
            let live_badge = format_live_windows_badge(count, loc);
            assert!(live_badge.contains(&count.to_string()));
            assert_eq!(validate_single_language_copy(loc, &live_badge), Ok(()));
        }
    }
    // User-chosen ASCII workspace names stay intact in both locales and pass `en_US` directly.
    for ws in ["work", "media"] {
        let en = format_workspace_badge(ws, UiLocale::EnUs);
        assert_eq!(en, format!("Workspace: {ws}"));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));

        let zh = format_workspace_badge(ws, UiLocale::ZhCn);
        assert_eq!(zh, format!("指定工作区：{ws}"));
    }
}

#[test]
fn composer_resolve_window_rule_name_trims_and_pads_all_fallback_branches() {
    assert_eq!(
        resolve_window_rule_name("  My Rule  ", Some("Old"), "^a$", 7, UiLocale::EnUs),
        "My Rule"
    );
    assert_eq!(
        resolve_window_rule_name(" \t ", Some("  Saved  "), "^a$", 7, UiLocale::ZhCn),
        "Saved"
    );
    assert_eq!(
        resolve_window_rule_name("   ", Some("   "), "^org\\.app$", 7, UiLocale::EnUs),
        "^org\\.app$"
    );
    for (idx, suffix) in [(1, "#01"), (9, "#09"), (10, "#10"), (100, "#100")] {
        for loc in UiLocale::ALL {
            let name = resolve_window_rule_name("  ", None, "^a$", idx, loc);
            assert!(name.ends_with(suffix), "{name:?} missing {suffix}");
            assert_eq!(validate_single_language_copy(loc, &name), Ok(()));
        }
    }
}

#[test]
fn composer_escape_exact_regex_anchor_escapes_all_14_metacharacters_and_validates() {
    let raw_meta = r"\.+*?()|[]{}^$";
    let escaped = escape_exact_regex_anchor(raw_meta);
    assert_eq!(escaped, r"^\\\.\+\*\?\(\)\|\[\]\{\}\^\$$");
    assert!(validate_window_rule_regex(&escaped).is_ok());

    assert_eq!(escape_exact_regex_anchor("  "), "^$");
    assert!(validate_window_rule_regex(&escape_exact_regex_anchor("")).is_ok());

    let padded = escape_exact_regex_anchor("  org.mozilla.firefox  ");
    assert_eq!(padded, r"^org\.mozilla\.firefox$");
    assert!(validate_window_rule_regex(&padded).is_ok());
}

#[test]
fn composer_live_regex_validation_gates_valid_and_hostile_patterns() {
    for tpl in WINDOW_RULE_TEMPLATES {
        assert!(validate_window_rule_regex(tpl.app_id_regex).is_ok());
        if let Some(title_pat) = tpl.title_regex {
            assert!(validate_window_rule_regex(title_pat).is_ok());
        }
    }
    for valid in [
        r"^Alacritty$",
        r"^(firefox|chromium)$",
        r"^app[0-9]{1,3}$",
        r"^画中画$",
    ] {
        assert!(
            validate_window_rule_regex(valid).is_ok(),
            "expected valid: {valid:?}"
        );
    }

    let overlong = "a".repeat(1024);
    for invalid in [
        "",
        "(",
        ")",
        "(abc",
        "abc)",
        "[abc",
        "*abc",
        "+abc",
        "?abc",
        r"abc\",
        "foo\nbar",
        "foo\u{202E}bar",
        "foo\x1bbar",
        overlong.as_str(),
    ] {
        assert!(
            validate_window_rule_regex(invalid).is_err(),
            "expected invalid: {invalid:?}"
        );
    }
}

#[test]
fn composer_raw_regex_patterns_are_distinct_from_display_sanitized_text() {
    // Starter template regexes contain no controls/Bidi, so raw matches sanitized text.
    for tpl in WINDOW_RULE_TEMPLATES {
        assert_eq!(
            sanitize_composer_display_text(tpl.app_id_regex, STATUS_DISPLAY_MAX_CHARS),
            tpl.app_id_regex
        );
        if let Some(title_pat) = tpl.title_regex {
            assert_eq!(
                sanitize_composer_display_text(title_pat, STATUS_DISPLAY_MAX_CHARS),
                title_pat
            );
        }
    }

    // By contrast, raw regexes with repeated spaces or control chars MUST NOT be passed through
    // `sanitize_composer_display_text` because sanitization collapses spaces and strips controls.
    let multi_space = "^foo  bar$";
    assert_ne!(
        sanitize_composer_display_text(multi_space, STATUS_DISPLAY_MAX_CHARS),
        multi_space
    );
    let with_ctrl = "^foo\nbar$";
    assert!(validate_window_rule_regex(with_ctrl).is_err());
    assert!(
        validate_window_rule_regex(&sanitize_composer_display_text(
            with_ctrl,
            STATUS_DISPLAY_MAX_CHARS
        ))
        .is_ok()
    );
}

#[test]
fn composer_templates_with_optional_ratios_round_trip_cleanly_through_ui_and_validator() {
    for tpl in WINDOW_RULE_TEMPLATES {
        let mut candidate = tpl.to_rule(UiLocale::EnUs);
        let op = sanitize_ratio_for_ui(
            f64::from(candidate.opacity.unwrap_or(DEFAULT_OPACITY_RATIO as f32)),
            MIN_WINDOW_RULE_OPACITY,
            MAX_WINDOW_RULE_OPACITY,
        );
        let width = sanitize_ratio_for_ui(
            f64::from(
                candidate
                    .default_column_width_proportion
                    .unwrap_or(DEFAULT_WIDTH_RATIO as f32),
            ),
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        );
        assert!(
            (op - round_rule_ratio(f64::from(op), MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY))
                .abs()
                < 1e-6
        );
        assert!(
            (width
                - round_rule_ratio(
                    f64::from(width),
                    MIN_WINDOW_RULE_COLUMN_PROPORTION,
                    MAX_WINDOW_RULE_COLUMN_PROPORTION
                ))
            .abs()
                < 1e-6
        );
        candidate.opacity = Some(op);
        candidate.default_column_width_proportion = Some(width);
        let normalized = validate_custom_window_rule(&candidate)
            .unwrap_or_else(|e| panic!("template {} failed validation with ratios: {e}", tpl.id));
        assert_eq!(normalized.opacity, Some(op));
        assert_eq!(normalized.default_column_width_proportion, Some(width));
    }
}
