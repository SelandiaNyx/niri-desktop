//! Unit tests for `onboarding_strip` evaluators and strict single-language copy purity.

    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gtk4::prelude::*;
    use niridesk_design::{tr, validate_single_language_copy};
    use niridesk_ipc::{StudioTab, UiLocale};
    use niridesk_sys::{
        ArchMirrorEntry, ArchMirrorlistDocument, AurEnvironmentStatus, AurHelperPrefs,
        BootstrapProfileTier, DeprecatedPackagesAuditReport, Fcitx5CoreConfig, Fcitx5Diagnostics,
        Fcitx5FullState, Fcitx5InstalledPackages, Fcitx5PinyinConfig, Fcitx5ProfileSummary,
        Fcitx5UiConfig, FlaggedPackageAuditItem, ForeignPackageHealthStatus, InstalledTerminalInfo,
        MirrorProbeStatus, TerminalKind, TerminalStudioPrefs, TerminalStudioState,
    };

    use super::card::{OnboardingStripCtx, build_onboarding_strip_card, render_onboarding_strip};
    use super::evaluators::*;
    use crate::domains::{BadgeKind, DomainCoordinator};
    use crate::runtime::StudioRuntime;
    use std::path::PathBuf;

    fn sample_aur(helper: Option<&str>) -> AurEnvironmentStatus {
        AurEnvironmentStatus {
            paru_installed: helper == Some("paru"),
            yay_installed: helper == Some("yay"),
            active_helper: helper.map(ToOwned::to_owned),
            base_devel_installed: true,
            git_installed: true,
            curl_installed: true,
            reflector_installed: false,
            multilib_enabled: true,
            archlinuxcn_enabled: false,
            helper_prefs: AurHelperPrefs::default(),
            paru_prefs: AurHelperPrefs::default(),
            yay_prefs: AurHelperPrefs::default(),
            paru_conf_exists: false,
            yay_conf_exists: false,
        }
    }

    fn sample_mirrors(https_enabled: bool) -> ArchMirrorlistDocument {
        ArchMirrorlistDocument {
            raw_lines: Vec::new(),
            line_mirror_ids: Vec::new(),
            entries: vec![ArchMirrorEntry {
                id: 0,
                url: if https_enabled {
                    "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch".to_string()
                } else {
                    "http://mirror.example.org/archlinux/$repo/os/$arch".to_string()
                },
                enabled: https_enabled,
                region_header: None,
                comment_header: None,
                rtt_ms: None,
                probe_status: MirrorProbeStatus::Untested,
                probe_detail: None,
            }],
            source_exists: true,
        }
    }

    fn sample_fcitx5(installed: bool, has_im: bool, running: bool) -> Fcitx5FullState {
        Fcitx5FullState {
            diagnostics: Fcitx5Diagnostics {
                binary_installed: installed,
                configtool_installed: installed,
                running_pid: running.then_some(1234),
                profile_path: PathBuf::from("/tmp/profile"),
                profile_exists: has_im,
                profile: Fcitx5ProfileSummary {
                    default_im: has_im.then(|| "pinyin".to_string()),
                    configured_ims: if has_im {
                        vec!["keyboard-us".to_string(), "pinyin".to_string()]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
                env_xmodifiers: Some("@im=fcitx".to_string()),
                env_gtk_im_module: None,
                env_qt_im_module: None,
            },
            installed_packages: Fcitx5InstalledPackages::default(),
            available_ims: Vec::new(),
            core: Fcitx5CoreConfig::default(),
            ui: Fcitx5UiConfig::default(),
            pinyin: Fcitx5PinyinConfig::default(),
            electron_ime_flags_enabled: true,
            wayland_env_ready: true,
        }
    }

    fn sample_terminal(installed_default: Option<TerminalKind>) -> TerminalStudioState {
        TerminalStudioState {
            terminals: vec![InstalledTerminalInfo {
                kind: TerminalKind::Alacritty,
                binary: "alacritty".to_string(),
                display_name: "Alacritty".to_string(),
                installed: installed_default == Some(TerminalKind::Alacritty),
                is_default: installed_default == Some(TerminalKind::Alacritty),
                supports_overrides: true,
                supports_live_reload: true,
                config_path: None,
                override_path: None,
                override_active: false,
            }],
            active_default: installed_default,
            active_default_raw: installed_default.map(|k| k.binary_name().to_string()),
            prefs: TerminalStudioPrefs::default(),
            installed_shells: vec!["/usr/bin/zsh".to_string()],
            current_shell: Some("/usr/bin/zsh".to_string()),
            starship_installed: false,
            starship_config_exists: false,
            starship_config_path: PathBuf::from("/tmp/starship.toml"),
        }
    }

    fn sample_deprecated(
        aur_reachable: bool,
        total_foreign: usize,
        flagged_count: usize,
    ) -> DeprecatedPackagesAuditReport {
        let flagged = (0..flagged_count)
            .map(|i| FlaggedPackageAuditItem {
                name: format!("old-pkg-{i}"),
                installed_version: "1.0-1".to_string(),
                installed_desc: String::new(),
                status: ForeignPackageHealthStatus::Orphaned,
                aur_version: Some("1.0-1".to_string()),
                aur_url: "https://aur.archlinux.org/packages/old-pkg".to_string(),
                maintainer: None,
                num_votes: 0,
                replacements: Vec::new(),
            })
            .collect();
        DeprecatedPackagesAuditReport {
            total_foreign,
            flagged,
            healthy_count: total_foreign.saturating_sub(flagged_count),
            aur_reachable,
            warning: None,
        }
    }

    #[test]
    fn evaluators_classify_all_five_checks_and_offline_degradation() {
        for loc in UiLocale::ALL {
            let ready_items = vec![
                evaluate_aur_helper_check(&sample_aur(Some("paru")), loc),
                evaluate_mirrorlist_check(&sample_mirrors(true), loc),
                evaluate_fcitx5_check(&sample_fcitx5(true, true, true), loc),
                evaluate_terminal_check(&sample_terminal(Some(TerminalKind::Alacritty)), loc),
                evaluate_deprecated_packages_check(&sample_deprecated(true, 4, 0), loc),
            ];
            let summary = summarize_onboarding(&ready_items, loc);
            assert!(summary.all_ready);
            assert_eq!(summary.ready_count, 5);
            assert_eq!(summary.badge_kind, BadgeKind::Ok);
            assert!(
                summary.badge_text == "全部就绪 · 5/5" || summary.badge_text == "All Ready · 5/5"
            );

            // Offline check #5 degrades cleanly to Neutral Offline without failing
            let offline_item = evaluate_deprecated_packages_check(&sample_deprecated(false, 6, 0), loc);
            assert_eq!(offline_item.status, OnboardingCheckStatus::Offline);
            let mut offline_list = ready_items.clone();
            offline_list[4] = offline_item;
            let offline_sum = summarize_onboarding(&offline_list, loc);
            assert!(!offline_sum.all_ready);
            assert_eq!(offline_sum.needs_setup_count, 0);
            assert_eq!(offline_sum.offline_count, 1);
            assert_eq!(offline_sum.badge_kind, BadgeKind::Neutral);

            // Failing checks map cleanly to expected jump routes
            let failed = vec![
                evaluate_aur_helper_check(&sample_aur(None), loc),
                evaluate_mirrorlist_check(&sample_mirrors(false), loc),
                evaluate_fcitx5_check(&sample_fcitx5(false, false, false), loc),
                evaluate_terminal_check(&sample_terminal(None), loc),
                evaluate_deprecated_packages_check(&sample_deprecated(true, 3, 2), loc),
            ];
            assert_eq!(failed[0].target, (StudioTab::PackagesSecurity, "pkg-aur-onboarding"));
            assert_eq!(failed[1].target, (StudioTab::PackagesSecurity, "pkg-mirrorlist"));
            assert_eq!(failed[2].target, (StudioTab::DisplayInput, "input-fcitx5"));
            assert_eq!(failed[3].target, (StudioTab::Appearance, "appearance-terminal"));
            assert_eq!(
                failed[4].target,
                (StudioTab::PackagesSecurity, "pkg-deprecated-migration")
            );
            let fail_sum = summarize_onboarding(&failed, loc);
            assert!(!fail_sum.all_ready);
            assert_eq!(fail_sum.needs_setup_count, 5);
            assert_eq!(fail_sum.badge_kind, BadgeKind::Warn);
        }
    }

    #[test]
    fn all_onboarding_copy_passes_single_language_audit_in_both_locales() {
        for loc in UiLocale::ALL {
            let mut texts: Vec<String> = vec![
                tr(loc, "展开详情", "Show Checks").into(),
                tr(loc, "收起详情", "Hide Checks").into(),
                tr(loc, "检查中", "Checking").into(),
                tr(loc, "已就绪", "Ready").into(),
                tr(loc, "待配置", "Needs Setup").into(),
                tr(loc, "离线未核验", "Offline").into(),
                tr(loc, "正在检测新手就绪项…", "Checking readiness…").into(),
            ];

            let variants = [
                vec![
                    evaluate_aur_helper_check(&sample_aur(Some("paru")), loc),
                    evaluate_mirrorlist_check(&sample_mirrors(true), loc),
                    evaluate_fcitx5_check(&sample_fcitx5(true, true, true), loc),
                    evaluate_terminal_check(&sample_terminal(Some(TerminalKind::Alacritty)), loc),
                    evaluate_deprecated_packages_check(&sample_deprecated(true, 3, 0), loc),
                ],
                vec![
                    evaluate_aur_helper_check(&sample_aur(None), loc),
                    evaluate_mirrorlist_check(&sample_mirrors(false), loc),
                    evaluate_fcitx5_check(&sample_fcitx5(true, false, false), loc),
                    evaluate_terminal_check(&sample_terminal(None), loc),
                    evaluate_deprecated_packages_check(&sample_deprecated(false, 2, 0), loc),
                ],
                vec![
                    evaluate_aur_helper_check(&sample_aur(Some("yay")), loc),
                    evaluate_mirrorlist_check(&sample_mirrors(true), loc),
                    evaluate_fcitx5_check(&sample_fcitx5(true, true, false), loc),
                    evaluate_terminal_check(&sample_terminal(None), loc),
                    evaluate_deprecated_packages_check(&sample_deprecated(true, 5, 2), loc),
                ],
            ];

            for items in &variants {
                let sum = summarize_onboarding(items, loc);
                texts.push(sum.badge_text);
                texts.push(sum.summary_text);
                for it in items {
                    texts.push(it.title.to_string());
                    texts.push(it.detail.clone());
                    texts.push(it.action_label.to_string());
                }
            }
            let loading_sum = summarize_onboarding(&[], loc);
            texts.push(loading_sum.badge_text);
            texts.push(loading_sum.summary_text);
            let item5_checking = checking_deprecated_packages_item(loc);
            texts.push(item5_checking.title.to_string());
            texts.push(item5_checking.detail);

            for tier in [
                BootstrapProfileTier::Lite,
                BootstrapProfileTier::Standard,
                BootstrapProfileTier::Full,
            ] {
                texts.push(format_bootstrap_tier_suffix(tier, loc).to_string());
            }
            for t in texts {
                validate_single_language_copy(loc, &t)
                    .unwrap_or_else(|e| panic!("onboarding copy failed {loc}: {t:?} -> {e}"));
            }
        }
    }

    #[test]
    fn onboarding_strip_widget_auto_collapses_on_5_of_5_and_expands_on_gap() {
        crate::run_on_adw_test_thread(|| {
        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(toast_overlay, overlay_host, StudioTab::Home);
        let (runtime, _initial) = StudioRuntime::initialize_fast(true);

        let card = build_onboarding_strip_card(&runtime, &coord, UiLocale::ZhCn);
        assert!(card.has_css_class("nd-onboarding-strip"));
        assert!(card.has_css_class("pending"));

        // Find the header children and Revealer
        let mut children = Vec::new();
        let mut cur = card.first_child();
        while let Some(c) = cur {
            children.push(c.clone());
            cur = c.next_sibling();
        }
        assert_eq!(children.len(), 2);
        let header_row = children[0].clone().downcast::<gtk4::Box>().unwrap();
        let revealer = children[1].clone().downcast::<gtk4::Revealer>().unwrap();
        let list_box = revealer.child().unwrap().downcast::<gtk4::Box>().unwrap();

        // Extract header badge & toggle button
        let mut hdr_kids = Vec::new();
        let mut hc = header_row.first_child();
        while let Some(c) = hc {
            hdr_kids.push(c.clone());
            hc = c.next_sibling();
        }
        let header_icon = hdr_kids[0].clone().downcast::<gtk4::Image>().unwrap();
        let header_badge = hdr_kids[1].clone().downcast::<gtk4::Label>().unwrap();
        let summary_lbl = hdr_kids[2].clone().downcast::<gtk4::Label>().unwrap();
        let toggle_btn = hdr_kids[4].clone().downcast::<gtk4::Button>().unwrap();

        let items_state = Rc::new(RefCell::new(vec![
            evaluate_aur_helper_check(&sample_aur(Some("paru")), UiLocale::ZhCn),
            evaluate_mirrorlist_check(&sample_mirrors(true), UiLocale::ZhCn),
            evaluate_fcitx5_check(&sample_fcitx5(true, true, true), UiLocale::ZhCn),
            evaluate_terminal_check(&sample_terminal(Some(TerminalKind::Alacritty)), UiLocale::ZhCn),
            evaluate_deprecated_packages_check(&sample_deprecated(true, 2, 0), UiLocale::ZhCn),
        ]));
        let ctx = OnboardingStripCtx {
            coord: coord.clone(),
            loc: UiLocale::ZhCn,
            card: card.downgrade(),
            header_icon: header_icon.downgrade(),
            header_badge: header_badge.downgrade(),
            summary_lbl: summary_lbl.downgrade(),
            toggle_btn: toggle_btn.downgrade(),
            revealer: revealer.downgrade(),
            list_box: list_box.downgrade(),
            user_toggled: Rc::new(Cell::new(false)),
            items_state: Rc::clone(&items_state),
            bootstrap_tier: Rc::new(Cell::new(None)),
        };

        // 1. All 5 ready -> auto-collapsed green 1-line strip
        render_onboarding_strip(&ctx, true);
        assert!(card.has_css_class("ok"));
        assert!(card.has_css_class("collapsed"));
        assert!(!revealer.reveals_child());
        assert_eq!(header_badge.text().as_str(), "全部就绪 · 5/5");
        assert_eq!(toggle_btn.label().as_deref(), Some("展开详情"));

        // 2. Manual toggle expands details smoothly
        toggle_btn.emit_clicked();
        assert!(revealer.reveals_child());
        assert!(!card.has_css_class("collapsed"));
        assert_eq!(toggle_btn.label().as_deref(), Some("收起详情"));

        // 3. Reset user_toggled and test < 5/5 auto-expansion
        ctx.user_toggled.set(false);
        items_state.borrow_mut()[0] = evaluate_aur_helper_check(&sample_aur(None), UiLocale::ZhCn);
        render_onboarding_strip(&ctx, true);
        assert!(!card.has_css_class("ok"));
        assert!(revealer.reveals_child());
        assert_eq!(header_badge.text().as_str(), "待配置 · 4/5");
        assert_eq!(toggle_btn.label().as_deref(), Some("收起详情"));
        });
    }

