//! Crate-level unit tests for `niridesk-studio` domain catalog, CLI parsing,
//! jump-card resolution, and CSS/single-language invariants.

use std::path::PathBuf;
use super::*;
use gtk4::prelude::*;
use crate::runtime::StudioRuntime;
use crate::search_jump::build_jump_catalog;
use crate::window::build_studio_window;
use niridesk_design::validate_single_language_copy;
    use niridesk_sys::NiriKeybind;

    #[test]
    fn verifies_libadwaita_app_id_and_home_plus_ten_domain_single_language_catalog() {
        let (maj, min, _mic) = linked_adwaita_version();
        assert_eq!(maj, 1);
        assert!(min >= 5, "expected libadwaita >= 1.5, found 1.{min}");
        assert_eq!(APP_ID, "org.niridesk.Studio");
        assert_eq!(STUDIO_DOMAINS.len(), 11);
        assert_eq!(STUDIO_DOMAINS[0].tab, StudioTab::Home);
        for (idx, (desc, expected_tab)) in STUDIO_DOMAINS.iter().zip(StudioTab::ALL).enumerate() {
            assert_eq!(desc.tab, expected_tab);
            assert_eq!(expected_tab.index(), idx, "STUDIO_DOMAINS must stay index-aligned");
            validate_single_language_copy(UiLocale::ZhCn, desc.title_zh)
                .expect("domain title_zh must be pure ZhCn");
            validate_single_language_copy(UiLocale::ZhCn, desc.subtitle_zh)
                .expect("domain subtitle_zh must be pure ZhCn");
            validate_single_language_copy(UiLocale::EnUs, desc.title_en)
                .expect("domain title_en must be pure EnUs");
            validate_single_language_copy(UiLocale::EnUs, desc.subtitle_en)
                .expect("domain subtitle_en must be pure EnUs");
        }
    }

    #[test]
    fn parses_cli_home_plus_all_ten_tab_slugs_legacy_aliases_and_flags() {
        for tab in StudioTab::ALL {
            let parsed = parse_studio_cli([tab.as_slug()]).unwrap();
            assert_eq!(parsed.initial_tab, Some(tab));
        }

        // No slug -> no explicit tab (run_studio then lands on `Home`).
        assert_eq!(parse_studio_cli(Vec::<String>::new()).unwrap().initial_tab, None);
        for slug in ["home", "overview", "dashboard", "start", "--tab=home"] {
            assert_eq!(
                parse_studio_cli([slug]).unwrap().initial_tab,
                Some(StudioTab::Home),
                "slug '{slug}' must open Home"
            );
        }

        // Legacy 6-domain aliases remain 100% compatible
        assert_eq!(
            parse_studio_cli(["visual-themes"]).unwrap().initial_tab,
            Some(StudioTab::Appearance)
        );
        assert_eq!(
            parse_studio_cli(["wallpapers"]).unwrap().initial_tab,
            Some(StudioTab::Wallpapers)
        );
        assert_eq!(
            parse_studio_cli(["performance-hardware"]).unwrap().initial_tab,
            Some(StudioTab::PerformanceGaming)
        );
        assert_eq!(
            parse_studio_cli(["keybinds-config"]).unwrap().initial_tab,
            Some(StudioTab::ConfigsAudit)
        );

        let a2 = parse_studio_cli(["--self-test"]).unwrap();
        assert!(a2.self_test);

        let a3 = parse_studio_cli(["--render-screenshots", "/tmp/nd-shots", "audio-capture"])
            .unwrap();
        assert_eq!(a3.render_screenshots, Some(PathBuf::from("/tmp/nd-shots")));
        assert_eq!(a3.initial_tab, Some(StudioTab::AudioCapture));

        let a4 =
            parse_studio_cli(["--tab", "performance-gaming", "--card", "perf-scx-silicon"])
                .unwrap();
        assert_eq!(a4.initial_tab, Some(StudioTab::PerformanceGaming));
        assert_eq!(a4.initial_card.as_deref(), Some("perf-scx-silicon"));

        let a5 = parse_studio_cli(["--card=net-vpn"]).unwrap();
        assert_eq!(a5.initial_tab, None);
        assert_eq!(a5.initial_card.as_deref(), Some("net-vpn"));
        assert_eq!(resolve_card_tab("net-vpn"), Some(StudioTab::NetworkRemote));
        assert_eq!(
            resolve_card_tab("perf-scx-silicon"),
            Some(StudioTab::PerformanceGaming)
        );

        assert!(parse_studio_cli(["--card", "BadUpper"]).is_err());
        assert!(parse_studio_cli(["--card", "../escape"]).is_err());
        assert!(parse_studio_cli(["--card="]).is_err());
    }

    #[test]
    fn studio_shell_navigate_to_card_switches_tab_and_survives_hydration() {
        crate::run_on_adw_test_thread(|| {
        let (runtime, fast_initial) = StudioRuntime::initialize_fast(true).unwrap();
        let shell = build_studio_window(None, &runtime, &fast_initial, StudioTab::Home);
        shell.navigate_to_card(StudioTab::PerformanceGaming, "perf-scx-silicon");
        assert_eq!(
            *shell.coord.active_tab.borrow(),
            StudioTab::PerformanceGaming
        );
        assert_eq!(
            shell.stack.visible_child_name().as_deref(),
            Some("performance-gaming")
        );
        assert!(shell.coord.has_card("perf-scx-silicon"));

        let (_, hydrated) = StudioRuntime::initialize(true).unwrap();
        shell.apply_hydrated_data(hydrated);
        assert_eq!(
            *shell.coord.active_tab.borrow(),
            StudioTab::PerformanceGaming
        );
        assert!(shell.coord.has_card("perf-scx-silicon"));
        assert!(shell.can_go_back());
        assert!(!shell.can_go_forward());

        assert!(shell.go_back());
        assert_eq!(*shell.coord.active_tab.borrow(), StudioTab::Home);
        assert!(shell.can_go_forward());

        assert!(shell.go_forward());
        assert_eq!(
            *shell.coord.active_tab.borrow(),
            StudioTab::PerformanceGaming
        );

        // Locale switch preserves Back/Forward history cleanly.
        shell.set_locale(UiLocale::EnUs);
        assert!(shell.can_go_back());

        // Cold-start initial card replaces initial slot cleanly without creating redundant Back history.
        let (rt2, fast2) = StudioRuntime::initialize_fast(true).unwrap();
        let cold_shell = build_studio_window(None, &rt2, &fast2, StudioTab::ConfigsAudit);
        cold_shell.navigate_to_initial_card(StudioTab::ConfigsAudit, "pacnew-resolver");
        assert!(!cold_shell.can_go_back());
        // Preserve pending card jump even when `preserve_active` branch runs (`editor_dirty = true`).
        cold_shell.coord.editor_dirty.set(true);
        let (_, hydrated2) = StudioRuntime::initialize(true).unwrap();
        cold_shell.apply_hydrated_data(hydrated2);
        assert_eq!(*cold_shell.coord.active_tab.borrow(), StudioTab::ConfigsAudit);
        assert!(cold_shell.coord.has_card("pacnew-resolver"));

        shell.window.close();
        cold_shell.window.close();
        });
    }

    #[test]
    fn jump_catalog_passes_strict_single_language_copy_in_both_locales() {
        let sample_binds = vec![
            NiriKeybind {
                chord: "Mod+Space".into(),
                title: Some("Omni-Ray 启动器".into()),
                action: "spawn \"niridesk-ctl\" \"toggle\" \"launcher\"".into(),
                category: "apps".into(),
                allow_when_locked: false,
                repeat: None,
                cooldown_ms: None,
                source_file: PathBuf::from("binds/apps.kdl"),
                line: 12,
            },
            NiriKeybind {
                chord: "XF86AudioRaiseVolume".into(),
                title: None,
                action: "spawn \"wpctl\" \"set-volume\" \"@DEFAULT_AUDIO_SINK@\" \"5%+\"".into(),
                category: "media-system".into(),
                allow_when_locked: true,
                repeat: None,
                cooldown_ms: None,
                source_file: PathBuf::from("binds/media.kdl"),
                line: 8,
            },
        ];

        let catalog = build_jump_catalog(&sample_binds);
        assert!(catalog.len() >= 45);
        for item in &catalog {
            for loc in UiLocale::ALL {
                validate_single_language_copy(loc, item.title(loc)).unwrap_or_else(|e| {
                    panic!("JumpItem title failed {loc}: {:?} -> {e}", item.title(loc))
                });
                validate_single_language_copy(loc, item.subtitle(loc)).unwrap_or_else(|e| {
                    panic!(
                        "JumpItem subtitle failed {loc}: {:?} -> {e}",
                        item.subtitle(loc)
                    )
                });
                validate_single_language_copy(loc, item.badge(loc)).unwrap_or_else(|e| {
                    panic!("JumpItem badge failed {loc}: {:?} -> {e}", item.badge(loc))
                });
            }
        }

        // Verify `wallpapers-display-fit` is indexed and `badge_zh` participates in search scoring.
        assert!(
            catalog.iter().any(|item| matches!(
                item.action,
                search_jump::JumpAction::NavigateCard {
                    card_id: "wallpapers-display-fit",
                    ..
                }
            )),
            "missing wallpapers-display-fit in JumpCatalog"
        );
        let badge_hits = search_jump::search_jump_catalog(&catalog, "主题预设", 10);
        assert!(
            !badge_hits.is_empty(),
            "expected badge_zh match for 主题预设"
        );
        assert_eq!(
            i18n_helpers::localize_keychord_badge("Print", UiLocale::ZhCn),
            "截屏键"
        );
        assert_eq!(
            i18n_helpers::localize_keychord_badge("XF86Calculator", UiLocale::ZhCn),
            "计算器键"
        );
        assert!(
            !i18n_helpers::localize_keychord_badge("PauseBreak", UiLocale::ZhCn)
                .starts_with("Mod+"),
            "standalone keys must never fabricate a Mod+ prefix"
        );
    }

    #[test]
    fn parses_welcome_and_oobe_flags() {
        let p1 = parse_studio_cli(["--welcome"]).expect("parse --welcome");
        assert!(p1.open_welcome);
        assert_eq!(p1.initial_tab, None);
        let p2 = parse_studio_cli(["--oobe"]).expect("parse --oobe");
        assert!(p2.open_welcome);
    }
