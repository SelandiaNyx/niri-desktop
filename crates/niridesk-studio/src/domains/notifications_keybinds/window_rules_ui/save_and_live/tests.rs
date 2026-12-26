//! Unit tests for `window_rules_ui::save_and_live` pure sanitization, filtering/sorting,
//! error formatting, rule upsert, KDL escaping/round-trip, regex/rule validation,
//! template normalization, and EN/ZH single-language purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::window_rules::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER,
    CUSTOM_WINDOW_RULES_REL_PATH, MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, escape_kdl_string,
    parse_custom_window_rules_from_kdl, render_custom_window_rules_block,
    validate_custom_window_rule, validate_window_rule_regex,
};
use niridesk_sys::{CustomWindowRule, NiriWindow, NiriWindowLayout};

use super::super::templates_helpers::{
    WINDOW_RULE_TEMPLATES, escape_exact_regex_anchor, format_live_windows_badge,
    format_opacity_badge, format_picked_window_status, format_rules_badge,
    format_template_applied_status, format_width_badge, format_workspace_badge,
    resolve_window_rule_name, round_rule_ratio,
};
use super::sanitize::{
    STATUS_ERR_MAX_CHARS, WINDOW_APP_ID_MAX_CHARS, WINDOW_TITLE_MAX_CHARS,
    filter_and_sort_live_windows, format_save_error_message, sanitize_display_text,
    upsert_window_rule,
};

type WindowSummary<'a> = (u64, &'a str, bool);
type RatioCase = (f64, f32, f32, f32);
type KdlEscapeCase = (&'static str, &'static str);
type NameCase<'a> = (&'a str, Option<&'a str>, &'a str, usize, UiLocale, &'a str);

/// Exact canonical 17 Unicode Bidi/invisible format code points stripped across NiriDesk.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Neighboring non-Bidi Unicode code points that must never be falsely stripped.
const SAFE_BIDI_NEIGHBORS: [char; 6] = [
    '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2065}', '\u{FEFE}',
];

/// All 14 regex metacharacters that [`escape_exact_regex_anchor`] must backslash-escape.
const REGEX_META_CHARS: [char; 14] = [
    '\\', '.', '+', '*', '?', '(', ')', '|', '[', ']', '{', '}', '^', '$',
];

fn mock_window(id: u64, app_id: Option<&str>, is_focused: bool) -> NiriWindow {
    NiriWindow {
        id,
        title: Some(format!("Window {id}")),
        app_id: app_id.map(str::to_string),
        pid: None,
        workspace_id: Some(1),
        is_focused,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    }
}

fn mock_rule(id: &str, name: &str) -> CustomWindowRule {
    CustomWindowRule {
        id: id.to_string(),
        name: name.to_string(),
        app_id_regex: "^firefox$".to_string(),
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        opacity: None,
        block_out_from_screencast: false,
        default_column_width_proportion: None,
        open_on_workspace: None,
        enabled: true,
    }
}

#[test]
fn compile_time_caps_markers_and_rule_bounds_invariants() {
    const {
        assert!(STATUS_ERR_MAX_CHARS == 256);
        assert!(WINDOW_APP_ID_MAX_CHARS == 128);
        assert!(WINDOW_TITLE_MAX_CHARS == 256);
        assert!(WINDOW_APP_ID_MAX_CHARS <= WINDOW_TITLE_MAX_CHARS);
        assert!(CANONICAL_17_BIDI.len() == 17);
        assert!(MIN_WINDOW_RULE_OPACITY > 0.0);
        assert!(MIN_WINDOW_RULE_OPACITY < MAX_WINDOW_RULE_OPACITY);
        assert!(MAX_WINDOW_RULE_OPACITY <= 1.0);
        assert!(MIN_WINDOW_RULE_COLUMN_PROPORTION > 0.0);
        assert!(MIN_WINDOW_RULE_COLUMN_PROPORTION < MAX_WINDOW_RULE_COLUMN_PROPORTION);
        assert!(MAX_WINDOW_RULE_COLUMN_PROPORTION <= 1.0);
        assert!(CUSTOM_WINDOW_RULES_REL_PATH.len() > 4);
        assert!(CUSTOM_WINDOW_RULES_BEGIN_MARKER.as_bytes()[0] == b'/');
        assert!(CUSTOM_WINDOW_RULES_BEGIN_MARKER.as_bytes()[1] == b'/');
        assert!(CUSTOM_WINDOW_RULES_END_MARKER.as_bytes()[0] == b'/');
        assert!(CUSTOM_WINDOW_RULES_END_MARKER.as_bytes()[1] == b'/');
        assert!(WINDOW_RULE_TEMPLATES.len() == 4);
    }
}

#[test]
fn sanitize_display_text_strips_canonical_17_bidi_and_preserves_neighbors() {
    // Collapse line breaks/tabs into a single space before stripping control & Bidi chars.
    let raw = "  \u{202E}org.app\r\n\t\u{200E}demo\u{2066}\u{0007}  \u{061C}name\u{2069} ";
    assert_eq!(sanitize_display_text(raw, 64), "org.app demo name");

    for ch in CANONICAL_17_BIDI {
        let wrapped = format!("pre{ch}post");
        assert_eq!(sanitize_display_text(&wrapped, 16), "prepost", "bidi {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "", "only {ch:?}");
    }

    let mut combined = String::from("a");
    combined.extend(CANONICAL_17_BIDI);
    combined.push('b');
    assert_eq!(sanitize_display_text(&combined, 16), "ab");

    for ch in SAFE_BIDI_NEIGHBORS {
        assert!(
            !crate::domains::sanitize::is_bidi_or_invisible_format(ch),
            "false positive {ch:?}"
        );
        let wrapped = format!("x{ch}y");
        let expected = if ch.is_whitespace() {
            "x y".to_string()
        } else {
            wrapped.clone()
        };
        assert_eq!(sanitize_display_text(&wrapped, 8), expected, "neighbor {ch:?}");
    }
}

#[test]
fn sanitize_display_text_handles_all_c0_del_c1_and_unicode_whitespace() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_display_text(&wrapped, 16), expected, "ctrl {ch:?}");
    }
    assert_eq!(count, 65);

    let ws_mix = "\u{00A0}\u{2003}\u{2028}one\u{2029}\u{3000}two\u{000B}\u{000C}\u{0085}three\t\r\n";
    assert_eq!(sanitize_display_text(ws_mix, 64), "one two three");
}

#[test]
fn sanitize_display_text_truncates_on_scalar_boundaries_with_ellipsis() {
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta", 0), "");
    assert_eq!(sanitize_display_text("exact", 5), "exact");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_display_text("alpha \x07", 5), "alpha");

    let exact_app_id = "w".repeat(WINDOW_APP_ID_MAX_CHARS);
    assert_eq!(sanitize_display_text(&exact_app_id, WINDOW_APP_ID_MAX_CHARS), exact_app_id);

    let over_app_id = "w".repeat(WINDOW_APP_ID_MAX_CHARS + 5);
    let capped_app_id = sanitize_display_text(&over_app_id, WINDOW_APP_ID_MAX_CHARS);
    assert_eq!(capped_app_id.chars().count(), WINDOW_APP_ID_MAX_CHARS);
    assert!(capped_app_id.ends_with('…'));

    let over_title = "标 ".repeat(WINDOW_TITLE_MAX_CHARS);
    let capped_title = sanitize_display_text(&over_title, WINDOW_TITLE_MAX_CHARS);
    assert!(capped_title.chars().count() <= WINDOW_TITLE_MAX_CHARS);
    assert!(capped_title.ends_with('…'));
    assert!(!capped_title.ends_with(" …"));
}

#[test]
fn filter_and_sort_live_windows_drops_invisible_ids_and_orders_focused_first() {
    let all_bidi: String = CANONICAL_17_BIDI.iter().collect();
    let windows = vec![
        mock_window(10, None, true),
        mock_window(11, Some("   \t\n  "), false),
        mock_window(12, Some("\u{00A0}\u{2003}\u{3000}\u{0085}"), true),
        mock_window(13, Some(&all_bidi), false),
        mock_window(14, Some("\x00\x07\x1b\x7f\u{009F}"), true),
        mock_window(20, Some("zen-browser"), false),
        mock_window(30, Some("alacritty"), false),
        mock_window(25, Some("alacritty"), false),
        mock_window(40, Some("mpv"), true),
        mock_window(35, Some("alacritty"), true),
        mock_window(36, Some("alacritty"), true),
        mock_window(50, Some("a\u{202E}b"), false),
    ];

    let ordered = filter_and_sort_live_windows(windows);
    let summary: Vec<WindowSummary<'_>> = ordered
        .iter()
        .map(|w| (w.id, w.app_id.as_deref().unwrap_or(""), w.is_focused))
        .collect();

    assert_eq!(
        summary,
        vec![
            (35, "alacritty", true),
            (36, "alacritty", true),
            (40, "mpv", true),
            (25, "alacritty", false),
            (30, "alacritty", false),
            (50, "a\u{202E}b", false),
            (20, "zen-browser", false),
        ]
    );

    assert!(filter_and_sort_live_windows(Vec::new()).is_empty());
    assert!(
        filter_and_sort_live_windows(vec![
            mock_window(1, None, true),
            mock_window(2, Some(""), false),
            mock_window(3, Some(&all_bidi), true),
        ])
        .is_empty()
    );
}

#[test]
fn format_save_error_message_sanitizes_and_bounds_at_status_err_cap() {
    assert_eq!(
        format_save_error_message("Save failed", "\u{202E}line1\n\tline2\u{0000}\u{2069}"),
        "Save failed (line1 line2)"
    );
    assert_eq!(format_save_error_message("Save failed", " \u{200E}\r\n "), "Save failed");
    assert_eq!(format_save_error_message("Save failed", ""), "Save failed");

    let all_bidi: String = CANONICAL_17_BIDI.iter().collect();
    assert_eq!(format_save_error_message("保存失败", &all_bidi), "保存失败");
    assert_eq!(format_save_error_message("保存失败", "\x00\x07\u{0085}\u{00A0}"), "保存失败");

    let exact_err = "e".repeat(STATUS_ERR_MAX_CHARS);
    assert_eq!(
        format_save_error_message("Base", &exact_err),
        format!("Base ({exact_err})")
    );

    let long_err = "错 ".repeat(STATUS_ERR_MAX_CHARS);
    let formatted = format_save_error_message("保存失败", &long_err);
    let detail = formatted
        .strip_prefix("保存失败 (")
        .and_then(|s| s.strip_suffix(')'))
        .expect("wrapped error detail");
    assert!(detail.chars().count() <= STATUS_ERR_MAX_CHARS);
    assert!(detail.ends_with('…'));
    assert!(!detail.ends_with(" …"));
}

#[test]
fn upsert_window_rule_replaces_in_place_appends_and_keeps_source_immutable() {
    let empty: Vec<CustomWindowRule> = Vec::new();
    let first = upsert_window_rule(&empty, mock_rule("r1", "First"));
    assert_eq!(first.len(), 1);
    assert!(empty.is_empty());

    let initial = vec![mock_rule("r1", "First"), mock_rule("r2", "Second")];
    let mut replacement = mock_rule("r1", "First Updated");
    replacement.enabled = false;
    replacement.opacity = Some(0.85);
    replacement.open_on_workspace = Some("dev".to_string());

    let updated = upsert_window_rule(&initial, replacement);
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[0].id, "r1");
    assert_eq!(updated[0].name, "First Updated");
    assert!(!updated[0].enabled);
    assert_eq!(updated[0].opacity, Some(0.85));
    assert_eq!(updated[0].open_on_workspace.as_deref(), Some("dev"));
    assert_eq!(updated[1].id, "r2");
    assert_eq!(initial[0].name, "First");

    let appended = upsert_window_rule(&updated, mock_rule("r3", "Third"));
    assert_eq!(appended.len(), 3);
    assert_eq!(appended[2].id, "r3");
    assert_eq!(appended[2].name, "Third");

    // Duplicate IDs in source slice: only the first slot is overwritten.
    let dup = vec![mock_rule("d1", "A"), mock_rule("d1", "B")];
    let dup_next = upsert_window_rule(&dup, mock_rule("d1", "A-new"));
    assert_eq!(dup_next[0].name, "A-new");
    assert_eq!(dup_next[1].name, "B");
}

#[test]
fn escape_kdl_string_escapes_delimiters_and_strips_bidi_and_controls() {
    let cases: [KdlEscapeCase; 6] = [
        ("", ""),
        ("plain-app", "plain-app"),
        (r#"a\b"c"#, r#"a\\b\"c"#),
        ("l1\nl2\rl3\tl4", r#"l1\nl2\rl3\tl4"#),
        (r"^org\.foo\.(bar|baz)$", r"^org\\.foo\\.(bar|baz)$"),
        ("中文\x00\x07\x1b\x7f\u{009F}规则", "中文规则"),
    ];
    for (raw, expected) in cases {
        assert_eq!(escape_kdl_string(raw), expected, "escape {raw:?}");
    }

    let mut bidi_raw = String::from("ok");
    bidi_raw.extend(CANONICAL_17_BIDI);
    bidi_raw.push_str("\x00\"\\");
    assert_eq!(escape_kdl_string(&bidi_raw), r#"ok\"\\"#);
}

#[test]
fn render_and_parse_custom_window_rules_kdl_round_trips_and_rejects_duplicates() {
    let mut r1 = mock_rule("rule_alpha-1", "浏览器规则");
    r1.app_id_regex = escape_exact_regex_anchor("org.mozilla.firefox");
    r1.title_regex = Some(r"^(Picture-in-Picture|画中画)$".to_string());
    r1.open_floating = true;
    r1.opacity = Some(0.9);
    r1.default_column_width_proportion = Some(0.75);
    r1.open_on_workspace = Some("web".to_string());
    r1.block_out_from_screencast = true;

    let mut r2 = mock_rule("rule_beta_2", "Disabled Rule");
    r2.enabled = false;
    r2.open_maximized = true;
    r2.open_fullscreen = true;

    let rendered = render_custom_window_rules_block(&[r1.clone(), r2.clone()])
        .expect("render valid window rules block");
    assert!(rendered.starts_with(CUSTOM_WINDOW_RULES_BEGIN_MARKER));
    assert!(rendered.trim_end().ends_with(CUSTOM_WINDOW_RULES_END_MARKER));
    assert!(rendered.contains("// window-rule {"));
    assert!(rendered.contains("block-out-from \"screen-capture\""));
    assert!(rendered.contains("default-column-width { proportion 0.75; }"));
    assert!(rendered.contains("open-on-workspace \"web\""));

    let parsed = parse_custom_window_rules_from_kdl(&rendered);
    assert_eq!(parsed, vec![r1, r2]);

    let dup_err = render_custom_window_rules_block(&[mock_rule("same", "A"), mock_rule("same", "B")]);
    assert!(dup_err.is_err(), "duplicate IDs must be rejected");

    let too_many: Vec<CustomWindowRule> = (0..257)
        .map(|i| mock_rule(&format!("r-{i}"), "bulk"))
        .collect();
    assert!(render_custom_window_rules_block(&too_many).is_err());
}

#[test]
fn escape_exact_regex_anchor_and_validate_live_rule_safety_boundaries() {
    let all_meta: String = REGEX_META_CHARS.iter().collect();
    let anchored = escape_exact_regex_anchor(&format!("  {all_meta}  "));
    assert!(anchored.starts_with('^') && anchored.ends_with('$'));
    assert_eq!(
        anchored,
        r"^\\\.\+\*\?\(\)\|\[\]\{\}\^\$$"
    );
    assert!(validate_window_rule_regex(&anchored).is_ok());

    // Raw Bidi/control chars remain unstripped by `escape_exact_regex_anchor`, so validation
    // rejects spoofed raw `app_id`s before any KDL write.
    for ch in CANONICAL_17_BIDI {
        let hostile = escape_exact_regex_anchor(&format!("org.app{ch}id"));
        assert!(validate_window_rule_regex(&hostile).is_err(), "reject bidi {ch:?}");
    }
    assert!(validate_window_rule_regex(&escape_exact_regex_anchor("a\nb")).is_err());
    assert!(validate_window_rule_regex("").is_err());
    assert!(validate_window_rule_regex("(unclosed").is_err());
    assert!(validate_window_rule_regex("a+*").is_err());
    assert!(validate_window_rule_regex(&"a".repeat(513)).is_err());
    assert!(validate_window_rule_regex(&"a".repeat(512)).is_ok());

    // Rule bounds: id, name, workspace, opacity, column proportion, empty-option normalization.
    let mut base = mock_rule("valid_ID-09", "  Clean Rule  ");
    base.title_regex = Some("   ".to_string());
    base.open_on_workspace = Some("  \t  ".to_string());
    base.opacity = Some(MIN_WINDOW_RULE_OPACITY);
    base.default_column_width_proportion = Some(MAX_WINDOW_RULE_COLUMN_PROPORTION);
    let clean = validate_custom_window_rule(&base).expect("boundary rule");
    assert_eq!(clean.name, "Clean Rule");
    assert_eq!(clean.title_regex, None);
    assert_eq!(clean.open_on_workspace, None);

    for bad_id in ["", "bad id", "bad.id", "中文", &"a".repeat(65)] {
        let mut r = mock_rule(bad_id, "ok");
        r.app_id_regex = "^ok$".to_string();
        assert!(validate_custom_window_rule(&r).is_err(), "bad id {bad_id:?}");
    }
    for bad_name in [&"n".repeat(129), "a\nb", "a\u{202E}b"] {
        let r = mock_rule("ok-id", bad_name);
        assert!(validate_custom_window_rule(&r).is_err(), "bad name");
    }
    for bad_ws in [&"w".repeat(65), "ws\n1", "ws\u{200B}1"] {
        let mut r = mock_rule("ok-id", "ok");
        r.open_on_workspace = Some(bad_ws.to_string());
        assert!(validate_custom_window_rule(&r).is_err(), "bad ws");
    }
    for bad_float in [0.19, 1.01, -0.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut r = mock_rule("ok-id", "ok");
        r.opacity = Some(bad_float);
        assert!(validate_custom_window_rule(&r).is_err(), "bad opacity {bad_float}");

        let mut r2 = mock_rule("ok-id", "ok");
        r2.default_column_width_proportion = Some(bad_float);
        assert!(validate_custom_window_rule(&r2).is_err(), "bad prop {bad_float}");
    }
}

#[test]
fn resolve_name_and_round_rule_ratio_handle_precedence_and_non_finite_values() {
    let name_cases: [NameCase<'_>; 6] = [
        ("  Custom  ", Some("Old"), "^app$", 3, UiLocale::EnUs, "Custom"),
        ("   ", Some("  Old Name  "), "^app$", 3, UiLocale::ZhCn, "Old Name"),
        ("", Some("   "), "^app$", 3, UiLocale::EnUs, "^app$"),
        ("", None, "^app$", 7, UiLocale::EnUs, "Window Rule #07"),
        ("  ", None, "^app$", 4, UiLocale::ZhCn, "窗口规则 #04"),
        ("", None, "^app$", 12, UiLocale::ZhCn, "窗口规则 #12"),
    ];
    for (raw, existing, pat, idx, loc, expected) in name_cases {
        assert_eq!(resolve_window_rule_name(raw, existing, pat, idx, loc), expected);
    }

    let ratio_cases: [RatioCase; 8] = [
        (0.556, 0.2, 1.0, 0.56),
        (0.554, 0.2, 1.0, 0.55),
        (0.05, 0.2, 1.0, 0.2),
        (2.5, 0.2, 1.0, 1.0),
        (f64::NAN, 0.2, 1.0, 0.2),
        (f64::INFINITY, 0.3, 1.0, 0.3),
        (f64::NEG_INFINITY, f32::NAN, 1.0, 0.0),
        (0.8, 0.9, 0.4, 0.9),
    ];
    for (raw, min, max, expected) in ratio_cases {
        let got = round_rule_ratio(raw, min, max);
        assert!((got - expected).abs() < 1e-6, "raw={raw} min={min} max={max} got={got}");
    }
}

#[test]
fn templates_and_status_badges_pass_validation_and_single_language_purity() {
    let sanitized_id = sanitize_display_text("org.foo\u{202E}bar", WINDOW_APP_ID_MAX_CHARS);
    assert_eq!(sanitized_id, "org.foobar");

    let rules = [mock_rule("r1", "A"), {
        let mut r = mock_rule("r2", "B");
        r.enabled = false;
        r
    }];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let sample_app = if loc.is_zh() { "示例应用" } else { sanitized_id.as_str() };
        let sample_ws = if loc.is_zh() { "工作区" } else { "dev" };
        let copies = [
            format_picked_window_status(sample_app, loc),
            format_live_windows_badge(0, loc),
            format_live_windows_badge(42, loc),
            format_rules_badge(&rules, loc),
            format_opacity_badge(0.85, loc),
            format_opacity_badge(f32::NAN, loc),
            format_opacity_badge(9.0, loc),
            format_width_badge(0.65, loc),
            format_width_badge(f32::NEG_INFINITY, loc),
            format_width_badge(0.01, loc),
            format_workspace_badge(sample_ws, loc),
        ];
        for copy in &copies {
            assert_eq!(
                validate_single_language_copy(loc, copy),
                Ok(()),
                "locale={loc:?} copy={copy:?}"
            );
        }

        for tpl in WINDOW_RULE_TEMPLATES {
            assert!(validate_custom_window_rule(&tpl.to_rule(loc)).is_ok());
            for text in [
                tpl.label(loc).to_string(),
                tpl.tooltip(loc).to_string(),
                format_template_applied_status(tpl, loc),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, &text),
                    Ok(()),
                    "tpl={} loc={loc:?} text={text:?}",
                    tpl.id
                );
            }
        }
    }

    assert_eq!(format_opacity_badge(f32::NAN, UiLocale::EnUs), "Opacity 20%");
    assert_eq!(format_width_badge(2.0, UiLocale::ZhCn), "列宽 100%");
    assert_eq!(format_rules_badge(&rules, UiLocale::EnUs), "1 / 2 Active");
    assert_eq!(format_rules_badge(&rules, UiLocale::ZhCn), "1 / 2 条已启用");
}
