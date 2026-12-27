//! Unit tests for `notifications_keybinds::window_rules_ui`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomWindowRule, MAX_WINDOW_RULE_OPACITY, MIN_WINDOW_RULE_OPACITY,
    validate_custom_window_rule, validate_window_rule_regex,
};

use super::templates_helpers::{
    WINDOW_RULE_TEMPLATES, escape_exact_regex_anchor, format_live_windows_badge,
    format_opacity_badge, format_picked_window_status, format_rules_badge,
    format_template_applied_status, format_width_badge, format_workspace_badge,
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

    #[test]
    fn round_rule_ratio_handles_non_finite_overflow_and_invalid_bounds() {
        // Rounding precision around half-step boundaries.
        assert!((round_rule_ratio(0.874, 0.1, 1.0) - 0.87).abs() < 1e-5);
        assert!((round_rule_ratio(0.875, 0.1, 1.0) - 0.88).abs() < 1e-5);
        assert!((round_rule_ratio(0.876, 0.1, 1.0) - 0.88).abs() < 1e-5);

        // Non-finite raw values fail closed to safe_min.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(round_rule_ratio(bad, 0.2, 1.0), 0.2);
        }
        // Extreme finite raw values clamp cleanly without NaN/Inf.
        assert_eq!(round_rule_ratio(f64::MAX, 0.2, 1.0), 1.0);
        assert_eq!(round_rule_ratio(f64::MIN, 0.2, 1.0), 0.2);
        assert_eq!(round_rule_ratio(-0.0, 0.0, 1.0), 0.0);

        // Invalid bounds: NaN min/max, inverted max < min, infinite bounds.
        assert_eq!(round_rule_ratio(0.5, f32::NAN, 1.0), 0.5);
        assert_eq!(round_rule_ratio(2.0, f32::NAN, f32::NAN), 1.0);
        assert_eq!(round_rule_ratio(0.5, 2.0, 1.0), 2.0);
        assert_eq!(round_rule_ratio(0.5, f32::INFINITY, f32::NEG_INFINITY), 0.5);
        assert_eq!(round_rule_ratio(5.0, -1.0, -2.0), 1.0);
    }

    #[test]
    fn badges_clamp_non_finite_values_and_count_enabled_rules() {
        let make_rule = |id: &str, enabled: bool| CustomWindowRule {
            id: id.to_string(),
            name: id.to_string(),
            app_id_regex: "^app$".to_string(),
            title_regex: None,
            open_floating: false,
            open_maximized: false,
            open_fullscreen: false,
            opacity: None,
            block_out_from_screencast: false,
            default_column_width_proportion: None,
            open_on_workspace: None,
            enabled,
        };

        let mixed = [
            make_rule("r1", true),
            make_rule("r2", false),
            make_rule("r3", true),
        ];
        assert_eq!(format_rules_badge(&mixed, UiLocale::ZhCn), "2 / 3 条已启用");
        assert_eq!(format_rules_badge(&mixed, UiLocale::EnUs), "2 / 3 Active");

        let min_op = (MIN_WINDOW_RULE_OPACITY * 100.0).round() as u32;
        let max_op = (MAX_WINDOW_RULE_OPACITY * 100.0).round() as u32;
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MIN] {
            assert_eq!(
                format_opacity_badge(bad, UiLocale::EnUs),
                format!("Opacity {min_op}%")
            );
            assert_eq!(
                format_width_badge(bad, UiLocale::EnUs),
                format!(
                    "Width {}%",
                    (niridesk_sys::MIN_WINDOW_RULE_COLUMN_PROPORTION * 100.0).round() as u32
                )
            );
        }
        assert_eq!(
            format_opacity_badge(f32::MAX, UiLocale::EnUs),
            format!("Opacity {max_op}%")
        );
        assert_eq!(
            format_width_badge(f32::MAX, UiLocale::ZhCn),
            format!(
                "列宽 {}%",
                (niridesk_sys::MAX_WINDOW_RULE_COLUMN_PROPORTION * 100.0).round() as u32
            )
        );

        for loc in UiLocale::ALL {
            for count in [0usize, 1, 99, usize::MAX] {
                assert_eq!(
                    validate_single_language_copy(loc, &format_live_windows_badge(count, loc)),
                    Ok(())
                );
            }
            assert_eq!(
                validate_single_language_copy(loc, &format_workspace_badge("2", loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_picked_window_status("", loc)),
                Ok(())
            );
        }
        assert!(format_workspace_badge("work", UiLocale::EnUs).contains("work"));
        assert!(format_workspace_badge("2", UiLocale::ZhCn).contains('2'));
        assert!(format_picked_window_status("org.gnome.Ptyxis", UiLocale::EnUs).contains("org.gnome.Ptyxis"));
        assert!(format_picked_window_status("org.gnome.Ptyxis", UiLocale::ZhCn).contains("org.gnome.Ptyxis"));
    }

    #[test]
    fn resolve_name_and_escape_regex_handle_whitespace_metachars_and_boundaries() {
        let unicode_ws: [char; 18] = [
            '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
            '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
            '\u{2005}', '\u{2028}', '\u{2029}', '\u{3000}',
        ];
        for ch in unicode_ws {
            let ws = ch.to_string();
            assert_eq!(
                resolve_window_rule_name(&ws, Some("Kept"), "^a$", 1, UiLocale::EnUs),
                "Kept"
            );
            assert_eq!(
                resolve_window_rule_name(&ws, Some(&ws), "^fallback$", 9, UiLocale::ZhCn),
                "^fallback$"
            );
            assert_eq!(escape_exact_regex_anchor(&ws), "^$");
        }

        // Index formatting boundaries including usize::MAX (no panic/overflow).
        assert_eq!(
            resolve_window_rule_name("", None, "^x$", 0, UiLocale::EnUs),
            "Window Rule #00"
        );
        assert_eq!(
            resolve_window_rule_name("", None, "^x$", 100, UiLocale::ZhCn),
            "窗口规则 #100"
        );
        assert!(
            resolve_window_rule_name("", None, "^x$", usize::MAX, UiLocale::EnUs)
                .starts_with("Window Rule #")
        );

        // All 14 regex metacharacters are escaped verbatim and pass validator.
        let all_meta = r"\.+*?()|[]{}^$";
        let escaped = escape_exact_regex_anchor(all_meta);
        assert_eq!(escaped, r"^\\\.\+\*\?\(\)\|\[\]\{\}\^\$$");
        assert!(validate_window_rule_regex(&escaped).is_ok());

        // CJK and emoji app IDs remain valid anchored regexes.
        let cjk = escape_exact_regex_anchor("  画中画🚀  ");
        assert_eq!(cjk, "^画中画🚀$");
        assert!(validate_window_rule_regex(&cjk).is_ok());
        assert_eq!(escape_exact_regex_anchor(""), "^$");
    }

    #[test]
    fn validator_boundary_for_controls_and_bidi_passed_through_helpers() {
        // NOTE: `escape_exact_regex_anchor` and `resolve_window_rule_name` only trim and
        // preserve characters verbatim; security rejection of all 65 C0/DEL/C1 controls
        // happens downstream in `niridesk_sys::validate_window_rule_regex` /
        // `validate_custom_window_rule`.
        let controls = (0x00u8..=0x1F)
            .chain(std::iter::once(0x7F))
            .chain(0x80u8..=0x9F)
            .map(char::from);
        let mut control_count = 0usize;
        for ch in controls {
            control_count += 1;
            let raw = format!("app{ch}id");
            let anchored = escape_exact_regex_anchor(&raw);
            assert!(
                validate_window_rule_regex(&anchored).is_err(),
                "control U+{:04X} must be rejected by regex validator",
                ch as u32
            );
            let rule = CustomWindowRule {
                id: "ctl-check".to_string(),
                name: resolve_window_rule_name(&raw, None, "^a$", 1, UiLocale::EnUs),
                app_id_regex: "^ok$".to_string(),
                title_regex: None,
                open_floating: true,
                open_maximized: false,
                open_fullscreen: false,
                opacity: None,
                block_out_from_screencast: false,
                default_column_width_proportion: None,
                open_on_workspace: None,
                enabled: true,
            };
            assert!(
                validate_custom_window_rule(&rule).is_err(),
                "control U+{:04X} must be rejected in rule name",
                ch as u32
            );
        }
        assert_eq!(control_count, 65);

        // NOTE: 17 Bidi/zero-width format characters are NOT stripped by
        // `resolve_window_rule_name` or `escape_exact_regex_anchor`; record current
        // validator behavior (accepted unless rejected upstream).
        let bidi_chars: [char; 17] = [
            '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
            '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{0590}', '\u{05D0}',
            '\u{0600}', '\u{200B}', '\u{FEFF}',
        ];
        for ch in bidi_chars {
            let raw = format!("app{ch}name");
            let anchored = escape_exact_regex_anchor(&raw);
            assert!(anchored.starts_with('^') && anchored.ends_with('$'));
            let resolved = resolve_window_rule_name(&raw, None, "^a$", 1, UiLocale::EnUs);
            assert_eq!(resolved, raw.trim());
        }
    }

    #[test]
    fn badges_cover_all_disabled_all_enabled_and_exact_ratio_bounds() {
        let make_rule = |id: &str, enabled: bool| CustomWindowRule {
            id: id.to_string(),
            name: id.to_string(),
            app_id_regex: "^app$".to_string(),
            title_regex: None,
            open_floating: false,
            open_maximized: false,
            open_fullscreen: false,
            opacity: None,
            block_out_from_screencast: false,
            default_column_width_proportion: None,
            open_on_workspace: None,
            enabled,
        };

        let all_off = [make_rule("a", false), make_rule("b", false)];
        assert_eq!(format_rules_badge(&all_off, UiLocale::EnUs), "0 / 2 Active");
        assert_eq!(format_rules_badge(&all_off, UiLocale::ZhCn), "0 / 2 条已启用");

        let all_on = [make_rule("a", true), make_rule("b", true)];
        assert_eq!(format_rules_badge(&all_on, UiLocale::EnUs), "2 / 2 Active");
        assert_eq!(format_rules_badge(&all_on, UiLocale::ZhCn), "2 / 2 条已启用");

        assert_eq!(
            format_opacity_badge(MIN_WINDOW_RULE_OPACITY, UiLocale::EnUs),
            format!("Opacity {}%", (MIN_WINDOW_RULE_OPACITY * 100.0).round() as u32)
        );
        assert_eq!(
            format_opacity_badge(MAX_WINDOW_RULE_OPACITY, UiLocale::ZhCn),
            format!("透明度 {}%", (MAX_WINDOW_RULE_OPACITY * 100.0).round() as u32)
        );
        assert_eq!(
            format_opacity_badge(-0.0, UiLocale::EnUs),
            format!("Opacity {}%", (MIN_WINDOW_RULE_OPACITY * 100.0).round() as u32)
        );
        assert_eq!(
            format_width_badge(0.505, UiLocale::EnUs),
            "Width 51%"
        );

        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &format_opacity_badge(0.75, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_width_badge(0.33, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_rules_badge(&all_on, loc)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(loc, &format_workspace_badge("   ", loc)),
                Ok(())
            );
        }
    }

    #[test]
    fn resolve_name_and_escape_regex_handle_already_anchored_and_trimmed_inputs() {
        // Already-anchored strings are escaped literally so they never double-anchor unescaped.
        let anchored = escape_exact_regex_anchor("^firefox$");
        assert_eq!(anchored, r"^\^firefox\$$");
        assert!(validate_window_rule_regex(&anchored).is_ok());

        // Non-empty input with surrounding Unicode whitespace is trimmed and takes priority.
        assert_eq!(
            resolve_window_rule_name("\u{3000}My Rule\u{00A0}", Some("Old"), "^a$", 2, UiLocale::EnUs),
            "My Rule"
        );
        // Whitespace-only existing name falls back to app_pat instead of returning blanks.
        assert_eq!(
            resolve_window_rule_name("", Some("\t  \n"), "^term$", 4, UiLocale::EnUs),
            "^term$"
        );
        // Unicode/emoji in workspace badge and picked window status are preserved intact.
        assert!(format_workspace_badge("工作", UiLocale::ZhCn).contains("工作"));
        assert!(format_picked_window_status("画中画🚀", UiLocale::EnUs).contains("画中画🚀"));
    }
