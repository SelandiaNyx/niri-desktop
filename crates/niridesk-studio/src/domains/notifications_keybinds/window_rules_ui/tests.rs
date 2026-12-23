//! Unit tests for `notifications_keybinds::window_rules_ui`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_OPACITY, MIN_WINDOW_RULE_OPACITY,
    validate_custom_window_rule, validate_window_rule_regex,
};

use super::templates_helpers::{
    WINDOW_RULE_TEMPLATES, escape_exact_regex_anchor, format_live_windows_badge,
    format_opacity_badge, format_rules_badge,
    format_template_applied_status, format_width_badge,
    resolve_window_rule_name, round_rule_ratio,
};


    #[test]
    fn ratio_rounding_and_fallback_name_preserve_existing_values() {
        // 0.87 MUST stay 0.87 (never snap down to 0.85!).
        let rounded = round_rule_ratio(0.87, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
        assert!((rounded - 0.87).abs() < 0.0001);

        // Editing an existing rule with empty input keeps its existing name instead of `len() + 1`.
        assert_eq!(
            resolve_window_rule_name("", Some("Keep Me"), "^firefox$", 5, UiLocale::EnUs),
            "Keep Me"
        );
        // Editing an existing rule whose previous name was empty falls back to app_pat.
        assert_eq!(
            resolve_window_rule_name("   ", Some(""), "^firefox$", 5, UiLocale::EnUs),
            "^firefox$"
        );
        // Creating a new rule with empty name uses 1-based index.
        assert_eq!(
            resolve_window_rule_name("", None, "^firefox$", 3, UiLocale::EnUs),
            "Window Rule #03"
        );
        assert_eq!(
            resolve_window_rule_name("", None, "^firefox$", 3, UiLocale::ZhCn),
            "窗口规则 #03"
        );
        assert_eq!(
            escape_exact_regex_anchor("org.keepassxc.KeePassXC"),
            r"^org\.keepassxc\.KeePassXC$"
        );
        assert_eq!(escape_exact_regex_anchor("Alacritty"), "^Alacritty$");
        assert!(validate_window_rule_regex(&escape_exact_regex_anchor("app[1]+(test)")).is_ok());
    }

    #[test]
    fn window_rules_ui_copy_and_badges_stay_strictly_single_language() {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &format_live_windows_badge(4, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_rules_badge(&[], loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_opacity_badge(0.9, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_width_badge(0.67, loc)),
                Ok(())
            );

            for s in [
                tr(loc, "Niri 应用窗口规则可视化构建", "Visual Niri Custom Window Rules"),
                tr(
                    loc,
                    "按应用标识与标题正则定制悬浮、最大化、全屏、透明度、列宽比例、目标工作区与防录屏隐私屏蔽，写入 custom-window-rules.kdl 前自动校验语法。",
                    "Customize per-app floating, maximized, fullscreen, opacity, column width, workspace placement, and screencast privacy block-out in custom-window-rules.kdl with niri validate gating.",
                ),
                tr(loc, "新建或编辑应用窗口规则", "Create or Edit Application Window Rule"),
                tr(loc, "规则名称（可选）", "Rule name (optional)"),
                tr(
                    loc,
                    "应用标识正则（必填，如：^Alacritty$）",
                    "App ID regex (required, e.g. ^firefox$)",
                ),
                tr(
                    loc,
                    "窗口标题正则（可选，如：^画中画$）",
                    "Title regex (optional, e.g. ^Picture)",
                ),
                tr(
                    loc,
                    "打开工作区（可选，如：2）",
                    "Workspace (optional, e.g. work or 2)",
                ),
                tr(loc, "默认悬浮", "Open Floating"),
                tr(loc, "默认最大化", "Open Maximized"),
                tr(loc, "默认全屏", "Open Fullscreen"),
                tr(loc, "防录屏隐私屏蔽", "Block from Screencast"),
                tr(loc, "自定义透明度", "Custom Opacity"),
                tr(loc, "默认列宽比例", "Column Width"),
                tr(loc, "防录屏隐私", "Screencast Block"),
                tr(loc, "校验并添加规则", "Validate & Add Rule"),
                tr(loc, "校验并保存修改", "Validate & Save Changes"),
                tr(loc, "取消编辑", "Cancel Edit"),
                tr(loc, "编辑", "Edit"),
                tr(loc, "删除", "Delete"),
                tr(
                    loc,
                    "修改仅写入独立的 custom-window-rules.kdl，并通过 Niri 语法校验后热重载生效。",
                    "Persisted exclusively in isolated custom-window-rules.kdl and hot-reloaded after niri validate passes.",
                ),
                tr(
                    loc,
                    "Niri 配置校验失败，已拦截写入并保留原有 custom-window-rules.kdl。",
                    "Niri config validation failed; custom-window-rules.kdl left unchanged.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc}): {s:?}"
                );
            }
        }
    }

    #[test]
    fn all_four_window_rule_templates_have_exact_expected_matchers_and_validate() {
        assert_eq!(WINDOW_RULE_TEMPLATES.len(), 4);

        let game = WINDOW_RULE_TEMPLATES[0].to_rule(UiLocale::EnUs);
        assert_eq!(game.app_id_regex, r"^(steam_app_|gamescope)");
        assert!(game.title_regex.is_none());
        assert!(game.open_fullscreen);
        assert!(!game.open_floating);

        let pip = WINDOW_RULE_TEMPLATES[1].to_rule(UiLocale::EnUs);
        assert_eq!(pip.app_id_regex, ".*");
        assert_eq!(pip.title_regex.as_deref(), Some(r"^(Picture-in-Picture|画中画)$"));
        assert!(pip.open_floating);
        assert!(!pip.open_fullscreen);

        let privacy = WINDOW_RULE_TEMPLATES[2].to_rule(UiLocale::EnUs);
        assert_eq!(privacy.app_id_regex, r"^(org\.keepassxc\.KeePassXC|Bitwarden)$");
        assert!(privacy.title_regex.is_none());
        assert!(privacy.block_out_from_screencast);

        let utility = WINDOW_RULE_TEMPLATES[3].to_rule(UiLocale::EnUs);
        assert_eq!(
            utility.app_id_regex,
            r"^(pavucontrol|nm-connection-editor|blueman-manager)$"
        );
        assert!(utility.title_regex.is_none());
        assert!(utility.open_floating);

        for tpl in WINDOW_RULE_TEMPLATES {
            for loc in UiLocale::ALL {
                let candidate = tpl.to_rule(loc);
                validate_window_rule_regex(&candidate.app_id_regex)
                    .unwrap_or_else(|e| panic!("invalid app_id_regex for {}: {e}", tpl.id));
                if let Some(ref title_pat) = candidate.title_regex {
                    validate_window_rule_regex(title_pat)
                        .unwrap_or_else(|e| panic!("invalid title_regex for {}: {e}", tpl.id));
                }
                let normalized = validate_custom_window_rule(&candidate)
                    .unwrap_or_else(|e| panic!("template {} failed rule validation: {e}", tpl.id));
                assert!(normalized.enabled);
                assert_eq!(normalized.name, tpl.label(loc));
            }
        }
    }

    #[test]
    fn window_rule_template_labels_tooltips_and_status_are_strictly_single_language() {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, tr(loc, "常用模板", "Templates")),
                Ok(())
            );
            for tpl in WINDOW_RULE_TEMPLATES {
                assert_eq!(
                    validate_single_language_copy(loc, tpl.label(loc)),
                    Ok(()),
                    "template label violation ({loc}, {})",
                    tpl.id
                );
                assert_eq!(
                    validate_single_language_copy(loc, tpl.tooltip(loc)),
                    Ok(()),
                    "template tooltip violation ({loc}, {})",
                    tpl.id
                );
                assert_eq!(
                    validate_single_language_copy(loc, &format_template_applied_status(tpl, loc)),
                    Ok(()),
                    "template status violation ({loc}, {})",
                    tpl.id
                );
            }
        }
    }

    #[test]
    fn window_rule_templates_render_valid_isolated_kdl_blocks() {
        let rules: Vec<CustomWindowRule> = WINDOW_RULE_TEMPLATES
            .iter()
            .map(|tpl| tpl.to_rule(UiLocale::EnUs))
            .collect();
        let kdl = niridesk_sys::window_rules::render_custom_window_rules_block(&rules)
            .expect("templates must render valid KDL block");
        assert!(kdl.contains(r#"match app-id="^(steam_app_|gamescope)""#));
        assert!(kdl.contains("open-fullscreen true"));
        assert!(kdl.contains(r#"match app-id=".*" title="^(Picture-in-Picture|画中画)$""#));
        assert!(kdl.contains("open-floating true"));
        assert!(kdl.contains(r#"match app-id="^(org\\.keepassxc\\.KeePassXC|Bitwarden)$""#));
        assert!(kdl.contains(r#"block-out-from "screen-capture""#));
        assert!(kdl.contains(r#"match app-id="^(pavucontrol|nm-connection-editor|blueman-manager)$""#));
    }

    #[test]
    fn window_rule_templates_have_unique_ids_and_non_conflicting_defaults() {
        let mut seen = std::collections::HashSet::new();
        for tpl in WINDOW_RULE_TEMPLATES {
            assert!(
                seen.insert(tpl.id),
                "duplicate window rule template id: {}",
                tpl.id
            );
            assert!(
                !(tpl.open_floating && tpl.open_fullscreen),
                "template {} must not conflict floating + fullscreen",
                tpl.id
            );
            assert!(
                !(tpl.open_maximized && tpl.open_fullscreen),
                "template {} must not conflict maximized + fullscreen",
                tpl.id
            );
            assert!(tpl.opacity.is_none());
            assert!(tpl.default_column_width_proportion.is_none());
            assert!(tpl.open_on_workspace.is_none());
        }
    }
