//! Unit tests for `notifications_keybinds::notif_rules::rules_list`.
//!
//! ## What This Module Owns
//! - Deterministic, display-free pure-Rust tests covering compile-time invariants, the canonical
//!   17-character Unicode Bidi/invisible-format predicate, exhaustive C0/DEL/C1 control filtering,
//!   Unicode whitespace collapsing, CJK/emoji/boundary truncation, fallback title formatting,
//!   raw-ID/raw-pattern mutation preservation, duplicate-ID semantics, and single-language copy
//!   purity for `rules_list`.
//!
//! ## What This Module Does NOT Own
//! - Live GTK widget lifecycle tests or SQLite/D-Bus persistence integration tests.
//! - Zero hardcoded host paths, zero `env::set_var`, and zero GTK display requirements.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{NotificationRule, NotificationRuleAction};

use super::super::helpers::{format_persist_feedback_message, localize_rule_title_and_pattern};
use super::add_form::next_rule_id;
use super::row_actions::{
    delete_rule_by_id, move_rule_down_by_id, move_rule_up_by_id, toggle_rule_by_id,
};
use super::sanitize::{
    RULE_ERROR_MAX_CHARS, RULE_PATTERN_MAX_CHARS, RULE_TITLE_MAX_CHARS, fallback_rule_title,
    sanitize_rule_display_text, sanitize_rule_title_for_display,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type RuleMoveFn = fn(&mut [NotificationRule], &str) -> bool;
type FallbackCase = (usize, &'static str, &'static str);
type TitleSanitizeCase = (&'static str, bool, usize, UiLocale, &'static str, bool);
type LocaleCopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if ALL_17_BIDI_CHARS[i] as u32 <= ALL_17_BIDI_CHARS[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn sample_rule(id: &str, name: &str, app_re: Option<&str>) -> NotificationRule {
    NotificationRule {
        id: id.to_string(),
        name: name.to_string(),
        enabled: true,
        app_name_regex: app_re.map(str::to_string),
        summary_regex: None,
        body_regex: None,
        category_regex: None,
        desktop_entry_regex: None,
        urgency_regex: None,
        action: NotificationRuleAction::MuteToDrawer,
    }
}

fn rich_rule(id: &str, action: NotificationRuleAction, enabled: bool) -> NotificationRule {
    NotificationRule {
        id: id.to_string(),
        name: format!("Rule\u{202E}-{id}"),
        enabled,
        app_name_regex: Some(format!("^app-{id}$")),
        summary_regex: Some(format!("sum\t{id}")),
        body_regex: Some(format!("body\n{id}")),
        category_regex: Some("im.received".to_string()),
        desktop_entry_regex: Some("org.example.Chat".to_string()),
        urgency_regex: Some("^critical$".to_string()),
        action,
    }
}

#[test]
fn const_invariants_and_canonical_17_bidi_predicate() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(RULE_TITLE_MAX_CHARS > 0 && RULE_TITLE_MAX_CHARS <= 256) };
    const { assert!(RULE_PATTERN_MAX_CHARS >= RULE_TITLE_MAX_CHARS) };
    const { assert!(RULE_ERROR_MAX_CHARS >= RULE_TITLE_MAX_CHARS) };
    const { assert!(RULE_ERROR_MAX_CHARS <= 512) };
    const { assert!(UiLocale::ALL.len() == 2) };
    const { assert!(std::mem::size_of::<NotificationRule>() > 0) };

    for ch in ALL_17_BIDI_CHARS {
        assert!(
            is_bidi_or_invisible_format(ch),
            "missing canonical Bidi/format char {ch:?}"
        );
    }

    for safe in [
        'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(safe),
            "unexpected Bidi/format match for {safe:?}"
        );
    }
}

#[test]
fn sanitize_rule_display_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    let dirty = "  \u{202E}Steam\x07\r\n\t  Alerts\u{2066}\u{061C}\u{200E}\u{200F}\u{0085}\u{001B}  ";
    let clean = sanitize_rule_display_text(dirty, 64);
    assert_eq!(clean, "Steam Alerts");
    assert!(!clean.chars().any(char::is_control));

    // Verify every single canonical Bidi/ZWSP/BOM char individually (wrapped and standalone).
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("A{ch}B");
        assert_eq!(
            sanitize_rule_display_text(&wrapped, 16),
            "AB",
            "failed to strip {ch:?} when wrapped"
        );
        let standalone = ch.to_string();
        assert_eq!(
            sanitize_rule_display_text(&standalone, 16),
            "",
            "failed to strip standalone {ch:?}"
        );
    }

    // Combined payload with all 17 canonical chars plus VT/FF/NEL token separators.
    let mut all_17 = String::from("A");
    all_17.extend(ALL_17_BIDI_CHARS);
    all_17.push_str("B\x0BC\x0CD\u{0085}E");
    assert_eq!(sanitize_rule_display_text(&all_17, 64), "AB C D E");

    // Exhaustive check across all 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) controls.
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen_controls = 0_usize;
    for ch in controls {
        seen_controls += 1;
        let wrapped = format!("L{ch}R");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "L R"
        } else {
            "LR"
        };
        assert_eq!(
            sanitize_rule_display_text(&wrapped, 16),
            expected,
            "control handling mismatch for {ch:?}"
        );
    }
    assert_eq!(seen_controls, 65);
}

#[test]
fn sanitize_rule_display_handles_unicode_whitespace_cjk_emoji_and_truncation_bounds() {
    // All Unicode whitespace variants collapse into single ASCII spaces and trim edges.
    let ws_mix = "\u{00A0}\u{2002}Alpha\u{2003}\u{2009}\u{202F}通知\u{2028}Beta\u{2029}\u{3000}🦀\u{00A0}";
    assert_eq!(sanitize_rule_display_text(ws_mix, 64), "Alpha 通知 Beta 🦀");

    // Truncation boundaries, trimming spaces immediately before `'…'`, and zero/one caps.
    assert_eq!(sanitize_rule_display_text("Alpha   Beta", 7), "Alpha…");
    assert_eq!(sanitize_rule_display_text("Alpha   Beta", 6), "Alpha…");
    assert_eq!(sanitize_rule_display_text("a b", 2), "a…");
    assert_eq!(sanitize_rule_display_text("Alpha   Beta", 0), "");
    assert_eq!(sanitize_rule_display_text("", 16), "");
    assert_eq!(sanitize_rule_display_text("Alpha", 1), "…");
    assert_eq!(sanitize_rule_display_text("A", 1), "A");
    assert_eq!(sanitize_rule_display_text("A ", 1), "A");
    assert_eq!(sanitize_rule_display_text("A\u{200B} ", 1), "A");
    assert_eq!(sanitize_rule_display_text("A\u{200B}B", 1), "…");

    // CJK & 4-byte emoji scalar-boundary truncation (never splits UTF-8 or emits `" …"`).
    assert_eq!(sanitize_rule_display_text("通知过滤规则测试", 4), "通知过…");
    assert_eq!(sanitize_rule_display_text("通知过滤", 4), "通知过滤");
    assert_eq!(sanitize_rule_display_text("通知 规则", 3), "通知…");
    assert_eq!(sanitize_rule_display_text("🦀🔔é中", 3), "🦀🔔…");
    assert_eq!(sanitize_rule_display_text("🦀🔔é", 3), "🦀🔔é");
    assert_eq!(sanitize_rule_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_rule_display_text("🦀a", 1), "…");

    // Leading invisible/control chars never consume the `max_chars` visible budget.
    let prefixed = format!(
        "{}{}{}",
        "\u{202E}\u{200B}\x00\x1B".repeat(20),
        "规".repeat(10),
        "\u{FEFF}\x07"
    );
    assert_eq!(
        sanitize_rule_display_text(&prefixed, 10),
        "规".repeat(10)
    );

    // Oversized pattern input is strictly bounded to `RULE_PATTERN_MAX_CHARS`.
    let oversized = "规则 ".repeat(RULE_PATTERN_MAX_CHARS + 50);
    let bounded = sanitize_rule_display_text(&oversized, RULE_PATTERN_MAX_CHARS);
    assert!(bounded.ends_with('…'));
    assert!(!bounded.ends_with(" …"));
    assert!(bounded.chars().count() <= RULE_PATTERN_MAX_CHARS);
    assert!(!bounded.chars().any(is_bidi_or_invisible_format));
}

#[test]
fn fallback_rule_title_formats_indices_and_passes_locale_purity() {
    let cases: [FallbackCase; 6] = [
        (0, "通知过滤规则 #01", "Notification Rule #01"),
        (1, "通知过滤规则 #02", "Notification Rule #02"),
        (8, "通知过滤规则 #09", "Notification Rule #09"),
        (9, "通知过滤规则 #10", "Notification Rule #10"),
        (98, "通知过滤规则 #99", "Notification Rule #99"),
        (99, "通知过滤规则 #100", "Notification Rule #100"),
    ];

    for (idx, expected_zh, expected_en) in cases {
        let zh = fallback_rule_title(idx, UiLocale::ZhCn);
        let en = fallback_rule_title(idx, UiLocale::EnUs);
        assert_eq!(zh, expected_zh);
        assert_eq!(en, expected_en);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
    }
}

#[test]
fn sanitize_rule_title_for_display_handles_fallbacks_flags_and_length_limits() {
    let cases: [TitleSanitizeCase; 8] = [
        (
            " \u{202E}\u{200B}\u{FEFF}\n\t\x07 ",
            true,
            1,
            UiLocale::ZhCn,
            "通知过滤规则 #02",
            false,
        ),
        (
            "\u{2066}\r\n\u{2069}",
            true,
            0,
            UiLocale::EnUs,
            "Notification Rule #01",
            false,
        ),
        (
            "\u{00A0}\u{2003}\u{3000}\u{2028}\u{2029}",
            true,
            4,
            UiLocale::ZhCn,
            "通知过滤规则 #05",
            false,
        ),
        (
            "",
            false,
            2,
            UiLocale::EnUs,
            "Notification Rule #03",
            false,
        ),
        (
            "Discord Mute",
            true,
            0,
            UiLocale::ZhCn,
            "Discord Mute",
            true,
        ),
        (
            "系统默认规则",
            false,
            0,
            UiLocale::ZhCn,
            "系统默认规则",
            false,
        ),
        (
            "  \u{202E}Mail\r\n\tAlerts\u{FEFF}  ",
            true,
            0,
            UiLocale::EnUs,
            "Mail Alerts",
            true,
        ),
        (
            "通知\u{200B}提醒\x07",
            true,
            3,
            UiLocale::ZhCn,
            "通知提醒",
            true,
        ),
    ];

    for (raw, is_user, idx, loc, expected_title, expected_is_user) in cases {
        let (title, actual_is_user) = sanitize_rule_title_for_display(raw, is_user, idx, loc);
        assert_eq!(title, expected_title, "input={raw:?} loc={loc}");
        assert_eq!(actual_is_user, expected_is_user, "input={raw:?} loc={loc}");
    }

    // Exact `RULE_TITLE_MAX_CHARS` visible CJK chars (even wrapped in Bidi/controls) do not truncate.
    let exact_title = format!("\u{202E}{}\x07\u{FEFF}", "通".repeat(RULE_TITLE_MAX_CHARS));
    let (exact_out, exact_user) =
        sanitize_rule_title_for_display(&exact_title, true, 0, UiLocale::ZhCn);
    assert_eq!(exact_out.chars().count(), RULE_TITLE_MAX_CHARS);
    assert!(!exact_out.ends_with('…'));
    assert!(exact_user);

    // `RULE_TITLE_MAX_CHARS + 1` truncates to `RULE_TITLE_MAX_CHARS` ending in `'…'`.
    let over_title = "测".repeat(RULE_TITLE_MAX_CHARS + 1);
    let (over_out, over_user) =
        sanitize_rule_title_for_display(&over_title, true, 0, UiLocale::ZhCn);
    assert_eq!(over_out.chars().count(), RULE_TITLE_MAX_CHARS);
    assert!(over_out.ends_with('…'));
    assert!(over_user);

    // A trailing space before the ellipsis boundary must be trimmed cleanly.
    let spaced_over = format!("{} tail", "a".repeat(RULE_TITLE_MAX_CHARS - 1));
    let (spaced_out, _) = sanitize_rule_title_for_display(&spaced_over, true, 0, UiLocale::EnUs);
    assert!(spaced_out.ends_with('…'));
    assert!(!spaced_out.ends_with(" …"));
    assert!(spaced_out.chars().count() <= RULE_TITLE_MAX_CHARS);

    // Integration with `localize_rule_title_and_pattern`: Bidi-only rule name falls back cleanly.
    let bidi_rule = sample_rule("bidi-id", " \u{202E}\u{200B}\u{FEFF}\x07 ", Some("^Steam$"));
    let (raw_t, raw_is_user, _, _) = localize_rule_title_and_pattern(&bidi_rule, 6, UiLocale::ZhCn);
    let (disp_t, disp_is_user) =
        sanitize_rule_title_for_display(&raw_t, raw_is_user, 6, UiLocale::ZhCn);
    assert_eq!(disp_t, "通知过滤规则 #07");
    assert!(!disp_is_user);
}

#[test]
fn rule_mutations_match_raw_ids_and_preserve_raw_patterns() {
    let raw_id_a = "rule-a\traw";
    let raw_id_b = "rule-b\u{202E}";
    let raw_pat_a = r"^Steam\s+Client$";
    let raw_pat_b = "(?i)discord\nchan";
    let mut rules = vec![
        sample_rule(raw_id_a, "Steam\u{202E}", Some(raw_pat_a)),
        sample_rule(raw_id_b, "Discord", Some(raw_pat_b)),
    ];

    // Normalized/stripped/padded variants must NEVER match raw IDs.
    for fake_id in [
        "rule-a raw",
        " rule-a\traw ",
        "rule-b",
        "rule-b\u{200B}",
        "",
        "nonexistent",
    ] {
        assert!(!toggle_rule_by_id(&mut rules, fake_id, false));
        assert!(!move_rule_up_by_id(&mut rules, fake_id));
        assert!(!move_rule_down_by_id(&mut rules, fake_id));
        assert!(!delete_rule_by_id(&mut rules, fake_id));
    }
    assert_eq!(rules.len(), 2);

    assert!(!move_rule_up_by_id(&mut rules, raw_id_a));
    assert!(!move_rule_down_by_id(&mut rules, raw_id_b));

    assert!(toggle_rule_by_id(&mut rules, raw_id_a, false));
    assert!(!rules[0].enabled);
    assert_eq!(rules[0].app_name_regex.as_deref(), Some(raw_pat_a));
    assert_eq!(rules[0].name, "Steam\u{202E}");

    assert!(move_rule_down_by_id(&mut rules, raw_id_a));
    assert_eq!(rules[0].id, raw_id_b);
    assert_eq!(rules[1].id, raw_id_a);
    assert_eq!(rules[0].app_name_regex.as_deref(), Some(raw_pat_b));

    assert!(move_rule_up_by_id(&mut rules, raw_id_a));
    assert_eq!(rules[0].id, raw_id_a);

    assert!(delete_rule_by_id(&mut rules, raw_id_a));
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, raw_id_b);

    // Single-element boundaries and empty-list rejections.
    assert!(!move_rule_up_by_id(&mut rules, raw_id_b));
    assert!(!move_rule_down_by_id(&mut rules, raw_id_b));
    assert!(delete_rule_by_id(&mut rules, raw_id_b));
    assert!(rules.is_empty());

    assert!(!toggle_rule_by_id(&mut rules, "", true));
    assert!(!move_rule_up_by_id(&mut rules, ""));
    assert!(!move_rule_down_by_id(&mut rules, ""));
    assert!(!delete_rule_by_id(&mut rules, ""));
}

#[test]
fn rule_mutations_preserve_all_fields_and_pin_duplicate_id_semantics() {
    let mut rules = vec![
        rich_rule("r1", NotificationRuleAction::MuteToDrawer, true),
        rich_rule("r2", NotificationRuleAction::OverrideUrgency(2), false),
        rich_rule("r3", NotificationRuleAction::IgnoreCompletely, true),
    ];

    let moves: [(RuleMoveFn, &str, [&str; 3]); 4] = [
        (move_rule_down_by_id, "r1", ["r2", "r1", "r3"]),
        (move_rule_down_by_id, "r1", ["r2", "r3", "r1"]),
        (move_rule_up_by_id, "r1", ["r2", "r1", "r3"]),
        (move_rule_up_by_id, "r1", ["r1", "r2", "r3"]),
    ];
    for (op, target, expected_order) in moves {
        assert!(op(&mut rules, target));
        let ids: Vec<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, expected_order);
    }

    // All optional regex fields, raw names, and actions stay untouched after swaps.
    assert_eq!(rules[0].name, "Rule\u{202E}-r1");
    assert_eq!(rules[1].action, NotificationRuleAction::OverrideUrgency(2));
    assert!(!rules[1].enabled);
    assert_eq!(rules[2].body_regex.as_deref(), Some("body\nr3"));
    assert_eq!(rules[2].category_regex.as_deref(), Some("im.received"));
    assert_eq!(
        rules[2].desktop_entry_regex.as_deref(),
        Some("org.example.Chat")
    );
    assert_eq!(rules[2].urgency_regex.as_deref(), Some("^critical$"));

    // Duplicate-ID contract: toggle/move/delete ALL operate only on the first matching index.
    let mut dupes = vec![
        sample_rule("dup", "First", Some("^a$")),
        sample_rule("other", "Middle", Some("^b$")),
        sample_rule("dup", "Second", Some("^c$")),
    ];
    assert!(toggle_rule_by_id(&mut dupes, "dup", false));
    assert!(!dupes[0].enabled);
    assert!(dupes[2].enabled);

    assert!(move_rule_down_by_id(&mut dupes, "dup"));
    assert_eq!(dupes[0].id, "other");
    assert_eq!(dupes[1].name, "First");
    assert_eq!(dupes[2].name, "Second");

    assert!(move_rule_up_by_id(&mut dupes, "dup"));
    assert_eq!(dupes[0].name, "First");
    assert_eq!(dupes[1].id, "other");
    assert_eq!(dupes[2].name, "Second");

    assert!(delete_rule_by_id(&mut dupes, "dup"));
    assert_eq!(dupes.len(), 2);
    assert_eq!(dupes[0].id, "other");
    assert_eq!(dupes[1].id, "dup");
    assert_eq!(dupes[1].name, "Second");

    assert!(delete_rule_by_id(&mut dupes, "dup"));
    assert_eq!(dupes.len(), 1);
    assert_eq!(dupes[0].id, "other");
    assert!(!delete_rule_by_id(&mut dupes, "dup"));

    // Empty raw ID matches only another empty raw ID.
    let mut empty_id_rules = vec![sample_rule("", "EmptyId", None), sample_rule("a", "A", None)];
    assert!(toggle_rule_by_id(&mut empty_id_rules, "", false));
    assert!(!empty_id_rules[0].enabled);
    assert!(empty_id_rules[1].enabled);
    assert!(delete_rule_by_id(&mut empty_id_rules, ""));
    assert_eq!(empty_id_rules.len(), 1);
    assert_eq!(empty_id_rules[0].id, "a");
}

#[test]
fn format_persist_feedback_sanitizes_and_bounds_daemon_and_io_details() {
    let base = "Rules saved, but notification daemon reload failed";
    let dirty = "  \u{202E}ipc\x07\r\n\t  timeout\u{2066}\u{001B}\u{FEFF}  ";
    let out = format_persist_feedback_message(base, dirty);
    assert_eq!(out, format!("{base} (ipc timeout)"));
    assert!(!out.chars().any(char::is_control));
    assert!(!out.chars().any(is_bidi_or_invisible_format));

    // Control-only or Bidi-only details collapse cleanly to `base` without empty `()`.
    for empty_like in ["", "   \t\r\n  ", "\u{202E}\u{200B}\u{FEFF}\x07\x1B"] {
        assert_eq!(format_persist_feedback_message(base, empty_like), base);
    }

    // Oversized error payloads are bounded to `RULE_ERROR_MAX_CHARS`.
    let oversized = "err ".repeat(RULE_ERROR_MAX_CHARS + 25);
    let bounded = format_persist_feedback_message(base, &oversized);
    let detail = bounded
        .strip_prefix(&format!("{base} ("))
        .and_then(|s| s.strip_suffix(')'))
        .expect("bounded detail wrapped in parens");
    assert!(detail.ends_with('…'));
    assert!(!detail.ends_with(" …"));
    assert!(detail.chars().count() <= RULE_ERROR_MAX_CHARS);
}

#[test]
fn next_rule_id_is_monotonic_and_collision_free_on_rapid_calls() {
    let mut seen = std::collections::HashSet::new();
    let mut prev_seq: Option<u64> = None;
    for _ in 0..64 {
        let id = next_rule_id();
        assert!(seen.insert(id.clone()), "duplicate generated rule id: {id}");
        let rest = id.strip_prefix("rule-").expect("rule- prefix");
        let (ts_part, seq_part) = rest.split_once('-').expect("rule-{ts}-{seq} format");
        assert!(!ts_part.is_empty() && ts_part.bytes().all(|b| b.is_ascii_digit()));
        let seq: u64 = seq_part.parse().expect("numeric sequence suffix");
        if let Some(prev) = prev_seq {
            assert!(seq > prev, "sequence must strictly increase: {prev} -> {seq}");
        }
        prev_seq = Some(seq);
    }
}

#[test]
fn rules_list_static_ui_copy_passes_single_language_validation() {
    let pairs: [LocaleCopyPair; 12] = [
        (
            "当前暂无自定义通知过滤规则，可在上方输入应用或标题正则快速添加。",
            "No custom notification rules configured yet. Add an application or summary rule above.",
        ),
        ("上移规则优先级", "Move rule up"),
        ("下移规则优先级", "Move rule down"),
        ("删除", "Delete"),
        ("已上移通知规则优先级。", "Moved notification rule higher in priority."),
        ("已下移通知规则优先级。", "Moved notification rule lower in priority."),
        ("确认删除该通知规则？", "Delete notification rule?"),
        ("删除规则", "Delete Rule"),
        ("已删除通知过滤规则。", "Deleted notification rule."),
        (
            "请至少填写应用匹配正则或标题匹配正则中的一项。",
            "Please enter at least an application regex or summary regex.",
        ),
        (
            "正则表达式语法无效，请检查括号、转义符或不支持的扩展语法。",
            "Invalid regular expression syntax; check brackets, escapes, or unsupported extensions.",
        ),
        (
            "已保存新通知过滤规则并写入本地数据库。",
            "Saved notification rule to persistent store.",
        ),
    ];

    for loc in UiLocale::ALL {
        for (zh, en) in pairs {
            let copy = tr(loc, zh, en);
            assert_eq!(
                validate_single_language_copy(loc, copy),
                Ok(()),
                "copy purity violation ({loc}): {copy:?}"
            );
        }

        let disp_title = fallback_rule_title(0, loc);
        let dynamic_msgs = if loc.is_zh() {
            [
                format!("启用通知规则 {disp_title}"),
                format!("上移通知规则 {disp_title}"),
                format!("下移通知规则 {disp_title}"),
                format!("删除通知规则 {disp_title}"),
                format!("即将永久删除规则“{disp_title}”，删除后将立即刷新通知守护进程。"),
            ]
        } else {
            [
                format!("Enable notification rule {disp_title}"),
                format!("Move notification rule {disp_title} up"),
                format!("Move notification rule {disp_title} down"),
                format!("Delete notification rule {disp_title}"),
                format!(
                    "Permanently delete rule \"{disp_title}\" and reload the notification daemon?"
                ),
            ]
        };
        for msg in dynamic_msgs {
            assert_eq!(
                validate_single_language_copy(loc, &msg),
                Ok(()),
                "dynamic copy violation ({loc}): {msg:?}"
            );
        }
    }
}
