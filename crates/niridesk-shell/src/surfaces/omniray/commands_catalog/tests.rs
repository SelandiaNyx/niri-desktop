//! Unit tests covering Omni-Ray command catalog purity, uniqueness, and 100% Studio parity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{RailStyle, StudioTab, UiLocale, is_valid_studio_card_id};
use niridesk_sys::desktop_modes::DesktopModeProfile;

use super::*;
use crate::state::{ShellModel, UiEvent};

    #[test]
    fn command_catalog_meets_counts_valid_ids_and_strict_single_language_copy() {
        assert!(
            OS_ACTIONS.len() >= 12,
            "expected >= 12 instant OS actions, found {}",
            OS_ACTIONS.len()
        );
        assert!(
            STUDIO_SETTINGS.len() >= 32,
            "expected >= 32 Studio setting entries, found {}",
            STUDIO_SETTINGS.len()
        );

        let checked = audit_command_catalog_copy().expect("command catalog copy audit");
        assert!(checked >= (12 + 32) * 6);

        // Verify Home + all 10 Studio domains are represented.
        for tab in StudioTab::ALL {
            assert!(
                STUDIO_SETTINGS.iter().any(|s| s.tab == tab),
                "STUDIO_SETTINGS missing coverage for {tab:?}"
            );
        }
    }

    #[test]
    fn studio_settings_have_no_duplicate_card_ids_and_include_all_wave5_to_6_cards() {
        use std::collections::HashSet;

        let mut seen_action_ids = HashSet::new();
        for action in OS_ACTIONS {
            assert!(
                seen_action_ids.insert(action.id),
                "duplicate OS action id '{}' in OS_ACTIONS",
                action.id
            );
        }

        let mut seen_card_ids = HashSet::new();
        for entry in STUDIO_SETTINGS {
            assert!(
                is_valid_studio_card_id(entry.card_id),
                "card_id '{}' failed is_valid_studio_card_id",
                entry.card_id
            );
            assert!(
                seen_card_ids.insert(entry.card_id),
                "duplicate card_id '{}' in STUDIO_SETTINGS",
                entry.card_id
            );
        }

        let expected_wave5_6 = [
            ("home-onboarding", StudioTab::Home),
            ("home-modes", StudioTab::Home),
            ("appearance-stage-policy", StudioTab::Appearance),
            ("appearance-terminal", StudioTab::Appearance),
            ("pkg-aur-onboarding", StudioTab::PackagesSecurity),
            ("pkg-deprecated-migration", StudioTab::PackagesSecurity),
            ("pkg-flatpak-sandbox", StudioTab::PackagesSecurity),
            ("pkg-live-containers", StudioTab::PackagesSecurity),
            ("pkg-mirrorlist", StudioTab::PackagesSecurity),
            ("pacman-options", StudioTab::ConfigsAudit),
            ("perf-device-tree", StudioTab::PerformanceGaming),
            ("perf-app-profiles", StudioTab::PerformanceGaming),
            ("perf-net-disk-io", StudioTab::PerformanceGaming),
            ("configs-user-env", StudioTab::ConfigsAudit),
            ("configs-portable-bundle", StudioTab::ConfigsAudit),
            ("storage-snapper-coredump", StudioTab::StorageServices),
            ("appearance-users-bio-locale", StudioTab::Appearance),
            ("pkg-firmware-trust", StudioTab::PackagesSecurity),
            ("audio-privacy-shield", StudioTab::AudioCapture),
            ("net-cups-printers", StudioTab::NetworkRemote),
            ("perf-usb-power", StudioTab::PerformanceGaming),
            ("perf-wakeup-sources", StudioTab::PerformanceGaming),
            ("appearance-accessibility", StudioTab::Appearance),
            ("appearance-rail-modules", StudioTab::Appearance),
            ("perf-power-endurance", StudioTab::PerformanceGaming),
        ];

        for (expected_id, expected_tab) in expected_wave5_6 {
            assert!(
                is_valid_studio_card_id(expected_id),
                "new card_id '{expected_id}' must match is_valid_studio_card_id"
            );
            let found = STUDIO_SETTINGS
                .iter()
                .find(|s| s.card_id == expected_id)
                .unwrap_or_else(|| panic!("missing Studio parity card_id '{expected_id}'"));
            assert_eq!(
                found.tab, expected_tab,
                "unexpected StudioTab for '{expected_id}'"
            );
        }

        assert_eq!(
            STUDIO_SETTINGS.len(),
            110,
            "expected full 100% parity (110 unique Studio cards) in STUDIO_SETTINGS"
        );
    }

    #[test]
    fn omniray_catalog_registers_home_modes_parity_entry() {
        let entry = STUDIO_SETTINGS
            .iter()
            .find(|s| s.card_id == "home-modes")
            .expect("expected home-modes in Omni-Ray STUDIO_SETTINGS");
        assert_eq!(entry.tab, StudioTab::Home);
        assert_eq!(entry.title(UiLocale::ZhCn), "一键场景模式");
        assert_eq!(entry.title(UiLocale::EnUs), "Quick Scene Modes");
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, entry.title(loc)), Ok(()));
            assert_eq!(validate_single_language_copy(loc, entry.subtitle(loc)), Ok(()));
        }
    }

    #[test]
    fn desktop_mode_os_actions_count_titles_and_ui_events_match_spec() {
        assert_eq!(
            OS_ACTIONS.len(),
            27,
            "expected 27 OS actions (26 existing + Welcome Guide)"
        );

        let expected = [
            (
                OsActionKind::FocusMode,
                "action-mode-focus",
                "专注模式",
                "Focus Mode",
                "focus",
            ),
            (
                OsActionKind::GamingMode,
                "action-mode-gaming",
                "游戏模式",
                "Gaming Mode",
                "gaming",
            ),
            (
                OsActionKind::PresentationMode,
                "action-mode-presentation",
                "演示模式",
                "Presentation Mode",
                "presentation",
            ),
            (
                OsActionKind::EcoMode,
                "action-mode-eco",
                "节能模式",
                "Eco Mode",
                "eco",
            ),
            (
                OsActionKind::UndoDesktopMode,
                "action-mode-undo",
                "恢复先前场景模式",
                "Restore Previous Mode",
                "undo",
            ),
        ];

        for (kind, id, title_zh, title_en, action_slug) in expected {
            let entry = OS_ACTIONS
                .iter()
                .find(|a| a.kind == kind)
                .unwrap_or_else(|| panic!("missing OS_ACTIONS entry for {kind:?}"));
            assert_eq!(entry.id, id);
            assert_eq!(entry.title(UiLocale::ZhCn), title_zh);
            assert_eq!(entry.title(UiLocale::EnUs), title_en);
            match entry.to_ui_event(UiLocale::ZhCn, RailStyle::FloatingIslands) {
                UiEvent::ApplyDesktopMode(got) => assert_eq!(got, action_slug),
                _ => panic!("expected UiEvent::ApplyDesktopMode({action_slug}) for {kind:?}"),
            }
        }
    }

    #[test]
    fn desktop_mode_actions_are_found_by_bilingual_palette_queries() {
        use crate::surfaces::omniray::query_engine::{OmniItem, query_command_palette_only};

        let cases = [
            ("focus", OsActionKind::FocusMode),
            ("gaming", OsActionKind::GamingMode),
            ("presentation", OsActionKind::PresentationMode),
            ("eco", OsActionKind::EcoMode),
            ("undo", OsActionKind::UndoDesktopMode),
            ("专注", OsActionKind::FocusMode),
            ("游戏", OsActionKind::GamingMode),
            ("演示", OsActionKind::PresentationMode),
            ("节能", OsActionKind::EcoMode),
            ("恢复", OsActionKind::UndoDesktopMode),
        ];

        for (query, expected_kind) in cases {
            let hits = query_command_palette_only(query);
            assert!(
                hits.iter().any(|item| matches!(
                    item,
                    OmniItem::OsAction(a, _) if a.kind == expected_kind
                )),
                "palette query '{query}' failed to surface {expected_kind:?}"
            );
        }
    }

    #[test]
    fn desktop_mode_actions_enforce_strict_single_language_copy_and_live_badges() {
        let mode_kinds = [
            OsActionKind::FocusMode,
            OsActionKind::GamingMode,
            OsActionKind::PresentationMode,
            OsActionKind::EcoMode,
            OsActionKind::UndoDesktopMode,
        ];

        for kind in mode_kinds {
            let entry = OS_ACTIONS.iter().find(|a| a.kind == kind).unwrap();
            for loc in UiLocale::ALL {
                assert_eq!(validate_single_language_copy(loc, entry.title(loc)), Ok(()));
                assert_eq!(validate_single_language_copy(loc, entry.subtitle(loc)), Ok(()));
                assert_eq!(validate_single_language_copy(loc, entry.badge(loc)), Ok(()));
            }
        }

        let active_states = [
            None,
            Some(DesktopModeProfile::Focus),
            Some(DesktopModeProfile::Gaming),
            Some(DesktopModeProfile::Presentation),
            Some(DesktopModeProfile::Eco),
        ];
        for active in active_states {
            for kind in mode_kinds {
                for loc in UiLocale::ALL {
                    if let Some(badge) = desktop_mode_live_badge_for_active(kind, active, loc) {
                        assert_eq!(
                            validate_single_language_copy(loc, badge),
                            Ok(()),
                            "live badge '{badge}' failed purity for {kind:?} active={active:?} loc={loc:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn desktop_mode_live_badge_highlights_active_mode_and_undo_label() {
        assert_eq!(
            desktop_mode_live_badge_for_active(OsActionKind::FocusMode, None, UiLocale::ZhCn),
            None
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                None,
                UiLocale::EnUs
            ),
            None
        );

        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::GamingMode,
                Some(DesktopModeProfile::Gaming),
                UiLocale::ZhCn
            ),
            Some("当前启用")
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::GamingMode,
                Some(DesktopModeProfile::Gaming),
                UiLocale::EnUs
            ),
            Some("Active")
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::FocusMode,
                Some(DesktopModeProfile::Gaming),
                UiLocale::EnUs
            ),
            None
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                Some(DesktopModeProfile::Presentation),
                UiLocale::ZhCn
            ),
            Some("撤销演示")
        );
        assert_eq!(
            desktop_mode_live_badge_for_active(
                OsActionKind::UndoDesktopMode,
                Some(DesktopModeProfile::Presentation),
                UiLocale::EnUs
            ),
            Some("Undo Present")
        );
    }

    #[test]
    fn desktop_mode_live_state_badge_skips_host_disk_in_ephemeral_models() {
        use niridesk_sys::{StateStore, UserDesktopState};

        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        assert!(model.ephemeral);
        for kind in [
            OsActionKind::FocusMode,
            OsActionKind::GamingMode,
            OsActionKind::PresentationMode,
            OsActionKind::EcoMode,
            OsActionKind::UndoDesktopMode,
        ] {
            let entry = OS_ACTIONS.iter().find(|a| a.kind == kind).unwrap();
            for loc in UiLocale::ALL {
                assert_eq!(entry.live_state_badge(&model, loc), None);
            }
        }
    }

    #[test]
    fn welcome_guide_os_action_emits_open_studio_welcome() {
        let entry = OS_ACTIONS
            .iter()
            .find(|a| a.kind == OsActionKind::OpenWelcomeGuide)
            .expect("missing OpenWelcomeGuide action");
        assert_eq!(entry.id, "action-welcome-guide");
        assert!(matches!(
            entry.to_ui_event(UiLocale::ZhCn, RailStyle::FloatingIslands),
            UiEvent::OpenStudioWelcome
        ));
    }

    const ALL_17_BIDI_CHARS: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    /// Exact 18 non-control Unicode whitespace scalar values (`char::is_whitespace() && !is_control()`):
    /// SPACE, NBSP, OGHAM, U+2000..=U+200A (11), LS, PS, NNBSP, MMSP, IDEOGRAPHIC SPACE.
    /// Wait: 1 + 1 + 1 + 11 + 2 + 1 + 1 + 1 = 19 with U+0020; excluding U+0020 leaves 18 non-ASCII.
    const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];

    fn all_65_c0_del_c1_controls() -> Vec<char> {
        let mut out = Vec::with_capacity(65);
        for cp in 0x0000_u32..=0x001F {
            out.push(char::from_u32(cp).unwrap());
        }
        out.push('\u{007F}');
        for cp in 0x0080_u32..=0x009F {
            out.push(char::from_u32(cp).unwrap());
        }
        out
    }

    fn assert_no_forbidden_catalog_chars(label: &str, text: &str, forbid_ascii_space: bool) {
        let controls = all_65_c0_del_c1_controls();
        for ch in text.chars() {
            assert!(
                !ALL_17_BIDI_CHARS.contains(&ch),
                "{label}: leaked Bidi/invisible char U+{:04X} in {text:?}",
                ch as u32
            );
            assert!(
                !controls.contains(&ch),
                "{label}: leaked control char U+{:04X} in {text:?}",
                ch as u32
            );
            assert!(
                !NON_CONTROL_NON_ASCII_WS_18.contains(&ch),
                "{label}: leaked non-ASCII Unicode WS U+{:04X} in {text:?}",
                ch as u32
            );
            if forbid_ascii_space {
                assert!(ch != ' ', "{label}: unexpected ASCII space in {text:?}");
            }
        }
    }

    #[test]
    fn unicode_character_fixture_sets_have_exact_cardinalities() {
        use std::collections::HashSet;

        assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
        assert_eq!(
            ALL_17_BIDI_CHARS.iter().copied().collect::<HashSet<_>>().len(),
            17
        );
        let controls = all_65_c0_del_c1_controls();
        assert_eq!(controls.len(), 65);
        assert!(controls.iter().all(|c| c.is_control()));
        assert_eq!(NON_CONTROL_NON_ASCII_WS_18.len(), 18);
        assert!(
            NON_CONTROL_NON_ASCII_WS_18
                .iter()
                .all(|c| c.is_whitespace() && !c.is_control() && *c != ' ')
        );
        // Cross-check the total non-control Unicode whitespace count in std is 19 (ASCII ' ' + 18).
        let std_non_ctrl_ws: Vec<char> = ('\0'..=char::MAX)
            .filter(|c| c.is_whitespace() && !c.is_control())
            .collect();
        assert_eq!(std_non_ctrl_ws.len(), 19);
        assert_eq!(std_non_ctrl_ws[0], ' ');
        assert_eq!(&std_non_ctrl_ws[1..], &NON_CONTROL_NON_ASCII_WS_18);
    }

    #[test]
    fn audit_command_catalog_copy_matches_exact_field_count_and_char_hygiene() {
        let checked = audit_command_catalog_copy().expect("audit_command_catalog_copy");
        let expected_fields = (OS_ACTIONS.len() + STUDIO_SETTINGS.len()) * UiLocale::ALL.len() * 3;
        assert_eq!(checked, expected_fields);
        assert_eq!(checked, (27 + 110) * 2 * 3);

        for action in OS_ACTIONS {
            assert_no_forbidden_catalog_chars("action.id", action.id, true);
            assert_no_forbidden_catalog_chars("action.icon_name", action.icon_name, true);
            assert_no_forbidden_catalog_chars("action.keywords", action.keywords, false);
            assert!(action.id.len() <= 128);
            assert!(action.icon_name.len() <= 128);
            assert!(action.keywords.len() <= 1024);
            if let Some(hint) = action.shortcut_hint {
                assert!(!hint.trim().is_empty());
                assert_eq!(hint, hint.trim());
                assert_no_forbidden_catalog_chars("action.shortcut_hint", hint, false);
            }
            for loc in UiLocale::ALL {
                for (name, val) in [
                    ("action.title", action.title(loc)),
                    ("action.subtitle", action.subtitle(loc)),
                    ("action.badge", action.badge(loc)),
                ] {
                    assert_eq!(val, val.trim(), "{name} outer WS for {}", action.id);
                    assert!(val.len() <= 512, "{name} exceeds 512 bytes for {}", action.id);
                    assert_no_forbidden_catalog_chars(name, val, false);
                }
            }
            assert_ne!(action.title(UiLocale::ZhCn), action.title(UiLocale::EnUs));
            assert_ne!(
                action.subtitle(UiLocale::ZhCn),
                action.subtitle(UiLocale::EnUs)
            );
        }

        for entry in STUDIO_SETTINGS {
            assert_no_forbidden_catalog_chars("setting.card_id", entry.card_id, true);
            assert_no_forbidden_catalog_chars("setting.icon_name", entry.icon_name, true);
            assert_no_forbidden_catalog_chars("setting.keywords", entry.keywords, false);
            assert!(entry.card_id.len() <= 128);
            assert!(entry.icon_name.len() <= 128);
            assert!(entry.keywords.len() <= 1024);
            for loc in UiLocale::ALL {
                for (name, val) in [
                    ("setting.title", entry.title(loc)),
                    ("setting.subtitle", entry.subtitle(loc)),
                    ("setting.badge", entry.badge(loc)),
                ] {
                    assert_eq!(val, val.trim(), "{name} outer WS for {}", entry.card_id);
                    assert!(
                        val.len() <= 512,
                        "{name} exceeds 512 bytes for {}",
                        entry.card_id
                    );
                    assert_no_forbidden_catalog_chars(name, val, false);
                }
            }
            assert_ne!(
                entry.title(UiLocale::ZhCn),
                entry.title(UiLocale::EnUs),
                "untranslated title for {}",
                entry.card_id
            );
        }
    }

    #[test]
    fn action_ids_and_studio_card_ids_are_disjoint_and_concat_matches_submodules() {
        use std::collections::HashSet;

        let action_ids: HashSet<&str> = OS_ACTIONS.iter().map(|a| a.id).collect();
        let card_ids: HashSet<&str> = STUDIO_SETTINGS.iter().map(|s| s.card_id).collect();
        assert_eq!(action_ids.len(), OS_ACTIONS.len());
        assert_eq!(card_ids.len(), STUDIO_SETTINGS.len());
        assert!(
            action_ids.is_disjoint(&card_ids),
            "OS_ACTIONS ids and STUDIO_SETTINGS card_ids must not collide"
        );

        let core_len = studio_core::STUDIO_SETTINGS_CORE.len();
        let sys_len = studio_system::STUDIO_SETTINGS_SYSTEM.len();
        assert_eq!(STUDIO_SETTINGS.len(), core_len + sys_len);
        for (idx, expected) in studio_core::STUDIO_SETTINGS_CORE
            .iter()
            .chain(studio_system::STUDIO_SETTINGS_SYSTEM.iter())
            .enumerate()
        {
            let actual = &STUDIO_SETTINGS[idx];
            assert_eq!(actual.card_id, expected.card_id);
            assert_eq!(actual.tab, expected.tab);
            assert_eq!(actual.icon_name, expected.icon_name);
        }

        let tab_sum: usize = StudioTab::ALL
            .iter()
            .map(|tab| STUDIO_SETTINGS.iter().filter(|s| s.tab == *tab).count())
            .sum();
        assert_eq!(tab_sum, STUDIO_SETTINGS.len());
    }

    #[test]
    fn palette_queries_handle_empty_bidi_control_unicode_ws_and_oversized_inputs() {
        use crate::surfaces::omniray::query_engine::{OmniItem, query_command_palette_only};

        let controls: String = all_65_c0_del_c1_controls().into_iter().collect();
        let bidi: String = ALL_17_BIDI_CHARS.into_iter().collect();
        let unicode_ws: String = NON_CONTROL_NON_ASCII_WS_18.into_iter().collect();
        let oversized = format!(
            "{}{}{}{}",
            "focus ".repeat(1024),
            bidi.repeat(32),
            controls.repeat(8),
            unicode_ws.repeat(32)
        );
        assert!(oversized.len() > 8192);

        for malformed in [
            "",
            "   ",
            controls.as_str(),
            bidi.as_str(),
            unicode_ws.as_str(),
            oversized.as_str(),
        ] {
            let _ = query_command_palette_only(malformed);
        }

        // Non-existent sentinel returns empty slice.
        assert!(
            query_command_palette_only("zzz-no-such-niridesk-command-xyz").is_empty(),
            "sentinel query must not match any catalog item"
        );

        // Case-insensitive and padded queries still resolve desktop mode actions.
        for (q, expected) in [
            ("  FOCUS  ", OsActionKind::FocusMode),
            ("GaMiNg", OsActionKind::GamingMode),
            ("ECO", OsActionKind::EcoMode),
        ] {
            let hits = query_command_palette_only(q);
            assert!(
                hits.iter().any(|item| matches!(
                    item,
                    OmniItem::OsAction(a, _) if a.kind == expected
                )),
                "query {q:?} failed to match {expected:?}"
            );
        }
    }

    #[test]
    fn desktop_mode_live_badge_returns_none_for_non_mode_actions_and_distinct_bilingual_text() {
        let mode_kinds = [
            OsActionKind::FocusMode,
            OsActionKind::GamingMode,
            OsActionKind::PresentationMode,
            OsActionKind::EcoMode,
            OsActionKind::UndoDesktopMode,
        ];
        let profiles = [
            None,
            Some(DesktopModeProfile::Focus),
            Some(DesktopModeProfile::Gaming),
            Some(DesktopModeProfile::Presentation),
            Some(DesktopModeProfile::Eco),
        ];

        for action in OS_ACTIONS {
            let is_mode = mode_kinds.contains(&action.kind);
            for active in profiles {
                let zh = desktop_mode_live_badge_for_active(action.kind, active, UiLocale::ZhCn);
                let en = desktop_mode_live_badge_for_active(action.kind, active, UiLocale::EnUs);
                if !is_mode {
                    assert_eq!(zh, None, "non-mode {:?} returned badge", action.kind);
                    assert_eq!(en, None, "non-mode {:?} returned badge", action.kind);
                } else if let (Some(z), Some(e)) = (zh, en) {
                    assert_ne!(z, e);
                    assert_no_forbidden_catalog_chars("live_badge.zh", z, false);
                    assert_no_forbidden_catalog_chars("live_badge.en", e, false);
                } else {
                    assert_eq!(zh.is_some(), en.is_some());
                }
            }
        }
    }
