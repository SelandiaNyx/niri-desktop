//! Unit tests for `notifications_keybinds::notif_rules`.

use super::helpers::{
    action_choices, format_dnd_button_label, format_history_count_badge,
    localize_rule_title_and_pattern, urgency_badge_meta, urgency_choices,
    validate_notification_regex,
};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NotificationRule, NotificationRuleAction, NotificationRuleEngine};

    use niridesk_design::validate_single_language_copy;

    #[test]
    fn notification_regex_validation_matches_ast_engine_and_rejects_pcre_extensions() {
        assert!(validate_notification_regex("").is_ok());
        assert!(validate_notification_regex("^Steam$").is_ok());
        assert!(validate_notification_regex("(foo|bar).*baz").is_ok());
        assert!(validate_notification_regex("(foo|bar)+").is_ok());
        assert!(validate_notification_regex("^(?i)(discord|vesktop)$").is_ok());
        assert!(validate_notification_regex(r"PANIC:\s+\d+").is_ok());
        assert!(validate_notification_regex("[a-z0-9_-]+").is_ok());
        assert!(validate_notification_regex("(?:foo|bar)").is_ok());
        // Escaped backslash before digit is a literal backslash + digit, NOT a backreference.
        assert!(validate_notification_regex(r"\\1").is_ok());
        assert!(validate_notification_regex(r"[\1]").is_ok());

        // Must reject malformed delimiters and unsupported PCRE2 lookarounds/backreferences.
        assert!(validate_notification_regex("[unclosed").is_err());
        assert!(validate_notification_regex("(unclosed").is_err());
        assert!(validate_notification_regex("extra)").is_err());
        assert!(validate_notification_regex("*leading").is_err());
        assert!(validate_notification_regex("(?!muted)Steam").is_err());
        assert!(validate_notification_regex("(?=alert)CI").is_err());
        assert!(validate_notification_regex(r"(foo)\1").is_err());
        assert!(validate_notification_regex(r"\1").is_err());
    }

    #[test]
    fn rule_title_preserves_user_english_content_and_flags_user_content_class() {
        let rule = NotificationRule {
            id: "discord-mute".into(),
            name: "Discord Mute".into(),
            enabled: true,
            app_name_regex: Some("(?i)discord".into()),
            summary_regex: None,
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        };
        let (title, title_user, pat, pat_user) =
            localize_rule_title_and_pattern(&rule, 0, UiLocale::ZhCn);
        assert_eq!(title, "Discord Mute");
        assert!(title_user);
        assert_eq!(pat, "应用：(?i)discord");
        assert!(pat_user);
    }

    #[test]
    fn notification_rule_matching_works_with_history_and_copy_stays_single_language() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-notif-domain-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let rules_path = dir.join("rules.json");
        let _ = std::fs::remove_file(&rules_path);
        assert!(
            niridesk_sys::NotificationRuleEngine::load(None, Some(&rules_path))
                .rules()
                .is_empty()
        );

        let rule = NotificationRule {
            id: "steam-silent".into(),
            name: "steam-silent".into(),
            enabled: true,
            app_name_regex: Some("^Steam$".into()),
            summary_regex: Some("Friend.*online".into()),
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        };
        let engine = NotificationRuleEngine::new(vec![rule]);
        engine
            .save(None, Some(&rules_path))
            .expect("save rule json");
        let reloaded = NotificationRuleEngine::load(None, Some(&rules_path));
        assert_eq!(reloaded.rules().len(), 1);
        let hit = reloaded.evaluate(&niridesk_sys::NotificationEvalInput {
            app_name: "Steam",
            summary: "Friend NiriDesk is now online",
            body: "",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(!hit.show_popup && hit.archive_to_drawer);
        assert_eq!(hit.matched_rule_id.as_deref(), Some("steam-silent"));

        for loc in UiLocale::ALL {
            for s in action_choices(loc) {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
            for s in urgency_choices(loc) {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
            for urg in [0_u8, 1, 2] {
                let (u_lbl, _) = urgency_badge_meta(urg, loc);
                assert_eq!(validate_single_language_copy(loc, u_lbl), Ok(()));
            }
            assert_eq!(
                validate_single_language_copy(loc, &format_history_count_badge(7, loc)),
                Ok(())
            );
            for enabled in [false, true] {
                assert_eq!(
                    validate_single_language_copy(loc, format_dnd_button_label(enabled, loc)),
                    Ok(())
                );
            }
            for s in [
                tr(loc, "最近通知历史与测试触发器", "Recent Notification History & Rule Tester"),
                tr(
                    loc,
                    "从本地 SQLite 数据库读取最近通知历史，并可即时发送测试桌面通知以验证上方规则匹配效果。",
                    "Browse recent desktop notifications from local SQLite storage and send a live test notification to verify your filter rules.",
                ),
                tr(loc, "发送测试通知", "Send Test Notification"),
                tr(loc, "刷新历史", "Refresh History"),
                tr(loc, "通知规则实时测试", "Notification Rule Live Test"),
                tr(
                    loc,
                    "用于验证应用通知过滤规则、静默收纳或紧急度覆盖是否即时生效。",
                    "Sent from Studio to verify notification filtering and urgency rules live.",
                ),
                tr(
                    loc,
                    "优先通过会话 D-Bus 发送，未检测到 D-Bus 服务时自动回退至系统通知接口。",
                    "Dispatches over session D-Bus first, falling back gracefully to notify-send.",
                ),
                tr(
                    loc,
                    "已通过会话 D-Bus 发送测试通知，可对照通知抽屉与下方历史确认规则效果。",
                    "Sent test notification via session D-Bus; check the drawer and history below.",
                ),
                tr(
                    loc,
                    "已通过系统通知接口发送测试通知，可对照下方历史确认规则效果。",
                    "Sent test notification via notify-send fallback; check history below.",
                ),
                tr(
                    loc,
                    "发送测试通知失败：未检测到可用的桌面通知服务。",
                    "Failed sending test notification: no notification daemon available.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc}): {s:?}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

