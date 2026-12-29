//! Unit tests for `notifications_keybinds::notif_rules`.
//!
//! ## What This Module Owns
//! - Deterministic, display-free pure-Rust tests covering compile-time invariants, action/urgency
//!   mapping & badge helpers, rule title/pattern localization, backreference & regex AST validation,
//!   feedback-message Bidi/control/whitespace/UTF-8 truncation sanitization, timestamp/count badges,
//!   `NotificationRuleEngine` JSON round-trip & malformed-input resilience, and single-language
//!   copy purity across `UiLocale::ALL`.
//!
//! ## What This Module Does NOT Own
//! - Live GTK widget lifecycle tests or D-Bus/SQLite daemon integration tests.
//! - Zero hardcoded host paths, zero `env::set_var`, and zero GTK display requirements.

use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NotificationEvalInput, NotificationRule, NotificationRuleAction, NotificationRuleEngine,
};

use super::helpers::{
    HISTORY_FETCH_LIMIT, action_choices, format_dnd_button_label, format_history_count_badge,
    format_persist_feedback_message, format_timestamp_badge, has_unescaped_backreference,
    index_to_rule_action, localize_rule_title_and_pattern, rule_action_label, urgency_badge_meta,
    urgency_choices, validate_notification_regex,
};
use super::rules_list::RULE_ERROR_MAX_CHARS;

type RegexCase = (&'static str, bool);
type BackrefCase = (&'static str, bool);
type ActionIndexCase = (u32, NotificationRuleAction);
type UrgencyBadgeCase = (u8, Option<&'static str>);
type LocaleCopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WHITESPACE: [char; 17] = [
    ' ', '\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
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

fn c0_del_c1_controls() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

fn empty_rule(id: &str, name: &str) -> NotificationRule {
    NotificationRule {
        id: id.into(),
        name: name.into(),
        enabled: true,
        app_name_regex: None,
        summary_regex: None,
        body_regex: None,
        category_regex: None,
        desktop_entry_regex: None,
        urgency_regex: None,
        action: NotificationRuleAction::MuteToDrawer,
    }
}

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "niridesk-notif-rules-test-{}-{tag}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create isolated temp dir");
    dir
}

#[test]
fn compile_time_constants_and_canonical_tables_hold() {
    const {
        assert!(HISTORY_FETCH_LIMIT > 0 && HISTORY_FETCH_LIMIT <= 1000);
        assert!(RULE_ERROR_MAX_CHARS >= 32 && RULE_ERROR_MAX_CHARS <= 1024);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(UNICODE_WHITESPACE.len() == 17);
        assert!(bidi_table_is_strictly_sorted());
    }
    assert_eq!(c0_del_c1_controls().len(), 65);
    assert!(
        UNICODE_WHITESPACE
            .iter()
            .copied()
            .all(char::is_whitespace)
    );
}

#[test]
fn has_unescaped_backreference_handles_escapes_classes_and_utf8() {
    let cases: &[BackrefCase] = &[
        ("", false),
        ("plain text", false),
        (r"\0", false),
        (r"\1", true),
        (r"\9", true),
        (r"(foo)\1", true),
        (r"\\1", false),
        (r"\\\1", true),
        (r"\\\\9", false),
        (r"[\1]", false),
        (r"[^\1]", false),
        (r"[]\1]", false),
        (r"[^]\1]", false),
        (r"[a-z]\1", true),
        (r"[\1", false),
        (r"a\", false),
        (r"通知🚀\1结束", true),
        (r"通知🚀\\1结束", false),
        (r"[\\]\1", true),
        (r"[\\1]", false),
    ];
    for &(pattern, expected) in cases {
        assert_eq!(
            has_unescaped_backreference(pattern),
            expected,
            "pattern={pattern:?}"
        );
    }
}

#[test]
fn notification_regex_validation_matrix_covers_ast_pcre_utf8_and_malformed() {
    let cases: &[RegexCase] = &[
        ("", true),
        ("^Steam$", true),
        ("(foo|bar).*baz", true),
        ("(foo|bar)+", true),
        ("^(?i)(discord|vesktop)$", true),
        (r"PANIC:\s+\d+", true),
        ("[a-z0-9_-]+", true),
        ("(?:foo|bar)", true),
        // Escaped backslash before digit is a literal backslash + digit, NOT a backreference.
        (r"\\1", true),
        (r"[\1]", true),
        ("鸣潮|异环|🔔", true),
        ("[unclosed", false),
        ("(unclosed", false),
        ("extra)", false),
        ("*leading", false),
        ("(?!muted)Steam", false),
        ("(?=alert)CI", false),
        ("(?<=pre)Steam", false),
        ("(?<!no)Steam", false),
        (r"(foo)\1", false),
        (r"\1", false),
        (r"\\\9", false),
        (r"[a-z]\2", false),
    ];
    for &(pattern, should_pass) in cases {
        assert_eq!(
            validate_notification_regex(pattern).is_ok(),
            should_pass,
            "pattern={pattern:?} expected ok={should_pass}"
        );
    }
}

#[test]
fn action_and_urgency_mappings_cover_all_variants_and_fallbacks() {
    let action_cases: &[ActionIndexCase] = &[
        (0, NotificationRuleAction::MuteToDrawer),
        (1, NotificationRuleAction::IgnoreCompletely),
        (2, NotificationRuleAction::OverrideUrgency(0)),
        (3, NotificationRuleAction::OverrideUrgency(1)),
        (4, NotificationRuleAction::OverrideUrgency(2)),
        (5, NotificationRuleAction::ShowNormal),
        (6, NotificationRuleAction::ShowNormal),
        (u32::MAX, NotificationRuleAction::ShowNormal),
    ];
    for &(idx, expected) in action_cases {
        assert_eq!(index_to_rule_action(idx), expected, "idx={idx}");
    }

    let badge_cases: &[UrgencyBadgeCase] = &[
        (0, None),
        (1, Some("nd-badge-accent")),
        (2, Some("nd-badge-err")),
        (3, Some("nd-badge-accent")),
        (u8::MAX, Some("nd-badge-accent")),
    ];
    for loc in UiLocale::ALL {
        let choices = action_choices(loc);
        assert_eq!(choices.len(), 6);
        for action in [
            NotificationRuleAction::MuteToDrawer,
            NotificationRuleAction::IgnoreCompletely,
            NotificationRuleAction::OverrideUrgency(0),
            NotificationRuleAction::OverrideUrgency(1),
            NotificationRuleAction::OverrideUrgency(2),
            NotificationRuleAction::OverrideUrgency(3),
            NotificationRuleAction::OverrideUrgency(u8::MAX),
            NotificationRuleAction::ShowNormal,
        ] {
            let lbl = rule_action_label(action, loc);
            assert!(!lbl.is_empty());
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
        for &(urg, expected_class) in badge_cases {
            let (lbl, css) = urgency_badge_meta(urg, loc);
            assert_eq!(css, expected_class, "loc={loc} urg={urg}");
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
        assert_ne!(
            format_dnd_button_label(false, loc),
            format_dnd_button_label(true, loc)
        );
    }
}

#[test]
fn rule_title_and_pattern_localization_handles_combinations_and_fallbacks() {
    // Named rule with English content preserves verbatim text and marks user-content class.
    let mut rule = empty_rule("discord-mute", "  Discord Mute  ");
    rule.app_name_regex = Some(" (?i)discord ".into());
    let (title, title_user, pat, pat_user) =
        localize_rule_title_and_pattern(&rule, 0, UiLocale::ZhCn);
    assert_eq!(title, "Discord Mute");
    assert!(title_user);
    assert_eq!(pat, "应用：(?i)discord");
    assert!(pat_user);

    // Unnamed / Unicode-whitespace-only rule falls back to localized numbered title.
    let mut unnamed = empty_rule("u1", "\u{00A0}\u{2003}\t\u{3000}");
    unnamed.app_name_regex = Some("   ".into());
    unnamed.summary_regex = Some("\t".into());
    unnamed.body_regex = Some("\u{3000}".into());
    // NOTE: `localize_rule_title_and_pattern` does not render `category_regex`,
    // `desktop_entry_regex`, or `urgency_regex`, so a rule matching only those fields displays
    // as "Global notification match".
    unnamed.category_regex = Some("^email$".into());
    unnamed.desktop_entry_regex = Some("thunderbird".into());
    unnamed.urgency_regex = Some("^2$".into());

    for loc in UiLocale::ALL {
        let (t, t_user, p, p_user) = localize_rule_title_and_pattern(&unnamed, 9, loc);
        assert!(!t_user);
        assert!(!p_user);
        assert!(t.contains("#10"), "unexpected title={t:?}");
        assert_eq!(validate_single_language_copy(loc, &t), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &p), Ok(()));
    }

    // All three rendered regex fields join with " · " in deterministic order.
    let mut triple = empty_rule("triple", "CI Alerts");
    triple.app_name_regex = Some("ci".into());
    triple.summary_regex = Some("fail".into());
    triple.body_regex = Some("panic".into());
    let (_, _, zh_pat, zh_user) = localize_rule_title_and_pattern(&triple, 0, UiLocale::ZhCn);
    let (_, _, en_pat, en_user) = localize_rule_title_and_pattern(&triple, 0, UiLocale::EnUs);
    assert!(zh_user && en_user);
    assert_eq!(zh_pat, "应用：ci · 标题：fail · 正文：panic");
    assert_eq!(en_pat, "App: ci · Summary: fail · Body: panic");
}

#[test]
fn format_persist_feedback_message_strips_bidi_controls_whitespace_and_caps_utf8() {
    let base = "Save failed";
    assert_eq!(format_persist_feedback_message(base, ""), base);
    assert_eq!(format_persist_feedback_message(base, "   \t\r\n  "), base);

    let ws_only: String = UNICODE_WHITESPACE.iter().collect();
    assert_eq!(format_persist_feedback_message(base, &ws_only), base);

    let bidi_only: String = ALL_17_BIDI_CHARS.iter().collect();
    assert_eq!(format_persist_feedback_message(base, &bidi_only), base);

    let ctrl_only: String = c0_del_c1_controls().into_iter().collect();
    assert_eq!(format_persist_feedback_message(base, &ctrl_only), base);

    // Embedded Bidi/controls are stripped; CR/LF/Unicode spaces separate tokens instead of fusing.
    let mut dirty = String::from("err");
    dirty.extend(ALL_17_BIDI_CHARS);
    dirty.push('\u{0000}');
    dirty.push('\u{007F}');
    dirty.push('\u{009B}');
    dirty.push('\n');
    dirty.push('\u{3000}');
    dirty.push_str("io");
    assert_eq!(format_persist_feedback_message(base, &dirty), "Save failed (err io)");

    // Exact cap and multibyte UTF-8 truncation never split scalars or exceed RULE_ERROR_MAX_CHARS.
    let exact = "x".repeat(RULE_ERROR_MAX_CHARS);
    let exact_msg = format_persist_feedback_message(base, &exact);
    assert_eq!(exact_msg, format!("{base} ({exact})"));

    let over_cjk = "错".repeat(RULE_ERROR_MAX_CHARS + 25);
    let cjk_msg = format_persist_feedback_message(base, &over_cjk);
    let detail_cjk = cjk_msg
        .strip_prefix("Save failed (")
        .and_then(|s| s.strip_suffix(')'))
        .expect("wrapped feedback format");
    assert!(detail_cjk.ends_with('…'));
    assert!(detail_cjk.chars().count() <= RULE_ERROR_MAX_CHARS);

    let over_emoji = "🚨".repeat(RULE_ERROR_MAX_CHARS + 10);
    let emoji_msg = format_persist_feedback_message(base, &over_emoji);
    let detail_emoji = emoji_msg
        .strip_prefix("Save failed (")
        .and_then(|s| s.strip_suffix(')'))
        .expect("wrapped feedback format");
    assert!(detail_emoji.ends_with('…'));
    assert!(detail_emoji.chars().count() <= RULE_ERROR_MAX_CHARS);
}

#[test]
fn history_count_and_timestamp_badges_handle_boundaries() {
    for loc in UiLocale::ALL {
        for count in [0_usize, 1, 7, 12_345, usize::MAX] {
            let badge = format_history_count_badge(count, loc);
            assert!(badge.contains(&count.to_string()));
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
    }

    // Sub-second truncation yields identical badge within the same second.
    assert_eq!(format_timestamp_badge(1_000), format_timestamp_badge(1_999));
    assert!(!format_timestamp_badge(0).is_empty());
    // Out-of-range timestamps must degrade to empty string without panicking.
    let _ = format_timestamp_badge(-1_000);
    assert_eq!(format_timestamp_badge(i64::MAX), "");
    assert_eq!(format_timestamp_badge(i64::MIN), "");
}

#[test]
fn notification_rule_engine_roundtrip_malformed_and_disabled_rules() {
    let dir = unique_temp_dir("engine");
    let rules_path = dir.join("rules.json");
    assert!(NotificationRuleEngine::load(None, Some(&rules_path)).rules().is_empty());

    // Malformed JSON degrades to an empty rule set instead of panicking.
    std::fs::write(&rules_path, "{broken json").expect("write malformed json");
    assert!(NotificationRuleEngine::load(None, Some(&rules_path)).rules().is_empty());

    let mut disabled = empty_rule("disabled-ignore", "disabled-ignore");
    disabled.enabled = false;
    disabled.app_name_regex = Some("^Steam$".into());
    disabled.action = NotificationRuleAction::IgnoreCompletely;

    let mut active = empty_rule("steam-silent", "steam-silent");
    active.app_name_regex = Some("^Steam$".into());
    active.summary_regex = Some("Friend.*online".into());
    active.action = NotificationRuleAction::MuteToDrawer;

    let mut urgency = empty_rule("ci-crit", "ci-crit");
    urgency.app_name_regex = Some("^CI$".into());
    urgency.action = NotificationRuleAction::OverrideUrgency(2);

    let engine = NotificationRuleEngine::new(vec![disabled, active, urgency]);
    std::fs::write(&rules_path, engine.export_json().unwrap()).expect("seed legacy rule export");
    let reloaded = NotificationRuleEngine::load(None, Some(&rules_path));
    assert_eq!(reloaded.rules().len(), 3);

    let hit = reloaded.evaluate(&NotificationEvalInput {
        app_name: "Steam",
        summary: "Friend NiriDesk is now online",
        body: "",
        category: "",
        desktop_entry: "",
        urgency: 1,
    });
    assert!(!hit.show_popup && hit.archive_to_drawer);
    assert_eq!(hit.matched_rule_id.as_deref(), Some("steam-silent"));

    let crit = reloaded.evaluate(&NotificationEvalInput {
        app_name: "CI",
        summary: "build",
        body: "",
        category: "",
        desktop_entry: "",
        urgency: 0,
    });
    assert_eq!(crit.effective_urgency, 2);
    assert_eq!(crit.matched_rule_id.as_deref(), Some("ci-crit"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn all_static_notification_ui_copy_is_single_language_pure() {
    let pairs: &[LocaleCopyPair] = &[
        ("最近通知历史与测试触发器", "Recent Notification History & Rule Tester"),
        (
            "从本地 SQLite 数据库读取最近通知历史，并可即时发送测试桌面通知以验证上方规则匹配效果。",
            "Browse recent desktop notifications from local SQLite storage and send a live test notification to verify your filter rules.",
        ),
        ("发送测试通知", "Send Test Notification"),
        ("刷新历史", "Refresh History"),
        ("通知规则实时测试", "Notification Rule Live Test"),
        (
            "用于验证应用通知过滤规则、静默收纳或紧急度覆盖是否即时生效。",
            "Sent from Studio to verify notification filtering and urgency rules live.",
        ),
        (
            "直接通过会话 D-Bus 桌面通知服务实时发送测试通知。",
            "Dispatches directly over session D-Bus (org.freedesktop.Notifications).",
        ),
        (
            "已通过会话 D-Bus 发送测试通知，可对照通知抽屉与下方历史确认规则效果。",
            "Sent test notification via session D-Bus; check the drawer and history below.",
        ),
        (
            "已通过兼容通知通道发送测试通知，可对照下方历史确认规则效果。",
            "Sent test notification via compatibility channel; check history below.",
        ),
        (
            "发送测试通知失败：未检测到可用的桌面通知服务。",
            "Failed sending test notification: no notification daemon available.",
        ),
        (
            "规则已保存，但通知服务热重载失败",
            "Rules saved, but notification daemon reload failed",
        ),
        (
            "保存通知规则失败，已回滚未保存的更改",
            "Failed saving notification rules; unsaved change reverted",
        ),
    ];

    for loc in UiLocale::ALL {
        for s in action_choices(loc) {
            assert_eq!(validate_single_language_copy(loc, s), Ok(()), "loc={loc} s={s:?}");
        }
        for s in urgency_choices(loc) {
            assert_eq!(validate_single_language_copy(loc, s), Ok(()), "loc={loc} s={s:?}");
        }
        for enabled in [false, true] {
            assert_eq!(
                validate_single_language_copy(loc, format_dnd_button_label(enabled, loc)),
                Ok(())
            );
        }
        for &(zh, en) in pairs {
            let text = tr(loc, zh, en);
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "copy violation ({loc}): {text:?}"
            );
        }
    }
}
