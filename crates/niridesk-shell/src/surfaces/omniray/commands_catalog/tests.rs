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
            109,
            "expected full 100% parity (109 unique Studio cards) in STUDIO_SETTINGS"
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
