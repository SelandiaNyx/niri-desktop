//! Unit tests for `notifications_keybinds::notif_rules::rules_list`.
//!
//! Covers Unicode Bidi/control display sanitization (including collapsing `\r`/`\n`/`\t` before
//! `is_control()` and trimming trailing spaces before `'…'`) and raw-ID/raw-pattern mutation
//! preservation across toggle, reorder, and delete operations.

use niridesk_ipc::UiLocale;
use niridesk_sys::{NotificationRule, NotificationRuleAction};

use super::row_actions::{
    delete_rule_by_id, move_rule_down_by_id, move_rule_up_by_id, toggle_rule_by_id,
};
use super::sanitize::{sanitize_rule_display_text, sanitize_rule_title_for_display};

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

#[test]
fn sanitize_rule_display_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    let dirty = "  \u{202E}Steam\x07\r\n\t  Alerts\u{2066}\u{061C}\u{200E}\u{200F}\u{0085}\u{001B}  ";
    let clean = sanitize_rule_display_text(dirty, 64);
    assert_eq!(clean, "Steam Alerts");
    assert!(!clean.chars().any(char::is_control));

    // Strip all 17 canonical Bidi/zero-width/BOM format chars and collapse VT/FF/NEL as spaces.
    let all_17 = concat!(
        "A\u{061C}",
        "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
        "\u{2060}",
        "\u{2066}\u{2067}\u{2068}\u{2069}",
        "\u{FEFF}B\x0BC\x0CD\u{0085}E",
    );
    assert_eq!(sanitize_rule_display_text(all_17, 64), "AB C D E");

    // Must trim trailing space right before the truncation ellipsis.
    assert_eq!(sanitize_rule_display_text("Alpha   Beta", 7), "Alpha…");
    assert_eq!(sanitize_rule_display_text("a b", 2), "a…");
    assert_eq!(sanitize_rule_display_text("Alpha   Beta", 0), "");
    assert_eq!(sanitize_rule_display_text("Alpha", 1), "…");

    // Control/Bidi/ZWSP/BOM-only user titles fall back to localized defaults and clear `title_is_user`.
    let (zh_fallback, zh_is_user) =
        sanitize_rule_title_for_display(" \u{202E}\u{200B}\u{FEFF}\n\t\x07 ", true, 1, UiLocale::ZhCn);
    assert_eq!(zh_fallback, "通知过滤规则 #02");
    assert!(!zh_is_user);

    let (en_fallback, en_is_user) =
        sanitize_rule_title_for_display("\u{2066}\r\n\u{2069}", true, 0, UiLocale::EnUs);
    assert_eq!(en_fallback, "Notification Rule #01");
    assert!(!en_is_user);

    // Ordinary user titles stay verbatim with `title_is_user` preserved.
    let (kept, kept_is_user) =
        sanitize_rule_title_for_display("Discord Mute", true, 0, UiLocale::ZhCn);
    assert_eq!(kept, "Discord Mute");
    assert!(kept_is_user);
}

#[test]
fn rule_mutations_match_raw_ids_and_preserve_raw_patterns() {
    let raw_id_a = "rule-a\traw";
    let raw_id_b = "rule-b";
    let raw_pat_a = r"^Steam\s+Client$";
    let raw_pat_b = "(?i)discord\nchan";
    let mut rules = vec![
        sample_rule(raw_id_a, "Steam\u{202E}", Some(raw_pat_a)),
        sample_rule(raw_id_b, "Discord", Some(raw_pat_b)),
    ];

    assert!(!move_rule_up_by_id(&mut rules, raw_id_a));
    assert!(!move_rule_down_by_id(&mut rules, raw_id_b));
    assert!(!toggle_rule_by_id(&mut rules, "rule-a raw", false));

    assert!(toggle_rule_by_id(&mut rules, raw_id_a, false));
    assert!(!rules[0].enabled);
    assert_eq!(rules[0].app_name_regex.as_deref(), Some(raw_pat_a));

    assert!(move_rule_down_by_id(&mut rules, raw_id_a));
    assert_eq!(rules[0].id, raw_id_b);
    assert_eq!(rules[1].id, raw_id_a);
    assert_eq!(rules[0].app_name_regex.as_deref(), Some(raw_pat_b));

    assert!(move_rule_up_by_id(&mut rules, raw_id_a));
    assert_eq!(rules[0].id, raw_id_a);

    assert!(!delete_rule_by_id(&mut rules, "rule-a raw"));
    assert_eq!(rules.len(), 2);
    assert!(delete_rule_by_id(&mut rules, raw_id_a));
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, raw_id_b);
}
