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

    #[test]
    fn aur_helper_check_handles_fallback_precedence_and_blank_active_helper() {
        for loc in UiLocale::ALL {
            // Explicit active_helper takes precedence over paru_installed.
            let mut both = sample_aur(Some("paru"));
            both.yay_installed = true;
            both.active_helper = Some("yay".to_string());
            let item = evaluate_aur_helper_check(&both, loc);
            assert_eq!(item.status, OnboardingCheckStatus::Ready);
            assert!(item.detail_is_user_content);
            assert!(item.detail.contains("yay"));

            // Fallback order when active_helper is None: paru > yay > None.
            let mut fallback_paru = sample_aur(None);
            fallback_paru.paru_installed = true;
            fallback_paru.yay_installed = true;
            assert!(evaluate_aur_helper_check(&fallback_paru, loc).detail.contains("paru"));

            let mut fallback_yay = sample_aur(None);
            fallback_yay.yay_installed = true;
            assert!(evaluate_aur_helper_check(&fallback_yay, loc).detail.contains("yay"));

            // NeedsSetup marks detail as static copy (not user content).
            let none_item = evaluate_aur_helper_check(&sample_aur(None), loc);
            assert_eq!(none_item.status, OnboardingCheckStatus::NeedsSetup);
            assert!(!none_item.detail_is_user_content);
            validate_single_language_copy(loc, &none_item.detail).unwrap();

            // NOTE: Potential prod bug in evaluate_aur_helper_check: empty/whitespace
            // active_helper is neither trimmed nor skipped in favor of paru_installed/yay_installed.
            let mut blank_active = sample_aur(None);
            blank_active.paru_installed = true;
            blank_active.active_helper = Some("   ".to_string());
            let blank_item = evaluate_aur_helper_check(&blank_active, loc);
            assert_eq!(blank_item.status, OnboardingCheckStatus::Ready);
            assert!(blank_item.detail.contains("   "));

            // NOTE: active_helper is trusted even when both *_installed flags are false.
            let mut ghost_active = sample_aur(None);
            ghost_active.active_helper = Some("paru".to_string());
            assert_eq!(
                evaluate_aur_helper_check(&ghost_active, loc).status,
                OnboardingCheckStatus::Ready
            );
        }
    }

    #[test]
    fn mirrorlist_check_edge_cases_and_malformed_urls() {
        let mk_entry = |id, url: &str, enabled| ArchMirrorEntry {
            id,
            url: url.to_string(),
            enabled,
            region_header: None,
            comment_header: None,
            rtt_ms: None,
            probe_status: MirrorProbeStatus::Untested,
            probe_detail: None,
        };
        let mk_doc = |entries, source_exists| ArchMirrorlistDocument {
            raw_lines: Vec::new(),
            line_mirror_ids: Vec::new(),
            entries,
            source_exists,
        };
        for loc in UiLocale::ALL {
            for (url, enabled, exists, expected) in [
                ("https://mirror.example/arch", false, true, OnboardingCheckStatus::NeedsSetup),
                ("http://mirror.example/arch", true, true, OnboardingCheckStatus::NeedsSetup),
                // NOTE: source_exists is ignored; enabled HTTPS entry still marks Ready.
                ("https://m.example/$repo", true, false, OnboardingCheckStatus::Ready),
                // NOTE: case-sensitive prefix rejects uppercase/leading-space, accepts bare "https://".
                ("HTTPS://m.example/$repo", true, true, OnboardingCheckStatus::NeedsSetup),
                (" https://m.example/$repo", true, true, OnboardingCheckStatus::NeedsSetup),
                ("https://", true, true, OnboardingCheckStatus::Ready),
            ] {
                let doc = mk_doc(vec![mk_entry(0, url, enabled)], exists);
                assert_eq!(evaluate_mirrorlist_check(&doc, loc).status, expected, "url={url:?}");
            }
            assert_eq!(
                evaluate_mirrorlist_check(&mk_doc(vec![], true), loc).status,
                OnboardingCheckStatus::NeedsSetup
            );
            let mixed = mk_doc(
                vec![
                    mk_entry(0, "https://one.example/$repo", true),
                    mk_entry(1, "https://two.example/$repo", false),
                    mk_entry(2, "http://three.example/$repo", true),
                    mk_entry(3, "https://four.example/$repo", true),
                ],
                true,
            );
            let mixed_item = evaluate_mirrorlist_check(&mixed, loc);
            assert_eq!(mixed_item.status, OnboardingCheckStatus::Ready);
            assert!(mixed_item.detail.contains('2'));
            validate_single_language_copy(loc, &mixed_item.detail).unwrap();
        }
    }

    #[test]
    fn fcitx5_check_covers_all_eight_boolean_combinations() {
        for loc in UiLocale::ALL {
            for installed in [false, true] {
                for has_im in [false, true] {
                    for running in [false, true] {
                        let item = evaluate_fcitx5_check(&sample_fcitx5(installed, has_im, running), loc);
                        assert_eq!(item.id, OnboardingCheckId::InputMethod);
                        assert!(!item.detail_is_user_content);
                        validate_single_language_copy(loc, &item.detail).unwrap();
                        if installed && has_im && running {
                            assert_eq!(item.status, OnboardingCheckStatus::Ready);
                        } else {
                            assert_eq!(item.status, OnboardingCheckStatus::NeedsSetup);
                            let expected = if !installed {
                                tr(loc, "未安装或未配置 Fcitx5", "Fcitx5 not installed")
                            } else if !has_im {
                                tr(loc, "Fcitx5 尚未添加输入法方案", "Fcitx5 not configured")
                            } else {
                                tr(loc, "Fcitx5 后台服务未运行", "Fcitx5 daemon not running")
                            };
                            assert_eq!(item.detail, expected);
                        }
                    }
                }
            }

            // NOTE: configured_ims containing only blank strings still passes !is_empty().
            let mut blank_im = sample_fcitx5(true, false, true);
            blank_im.diagnostics.profile.configured_ims = vec!["  ".to_string()];
            assert_eq!(
                evaluate_fcitx5_check(&blank_im, loc).status,
                OnboardingCheckStatus::Ready
            );
        }
    }

    #[test]
    fn terminal_check_edge_cases_and_user_content_flag() {
        for loc in UiLocale::ALL {
            let mut empty_list = sample_terminal(Some(TerminalKind::Alacritty));
            empty_list.terminals.clear();
            let missing = evaluate_terminal_check(&empty_list, loc);
            assert_eq!(missing.status, OnboardingCheckStatus::NeedsSetup);
            assert!(!missing.detail_is_user_content);

            let mut uninstalled_def = sample_terminal(Some(TerminalKind::Alacritty));
            uninstalled_def.terminals[0].installed = false;
            assert_eq!(
                evaluate_terminal_check(&uninstalled_def, loc).status,
                OnboardingCheckStatus::NeedsSetup
            );

            let mut mismatch = sample_terminal(Some(TerminalKind::Kitty));
            mismatch.terminals[0].installed = true;
            assert_eq!(
                evaluate_terminal_check(&mismatch, loc).status,
                OnboardingCheckStatus::NeedsSetup
            );

            // Duplicate entries where the first is uninstalled and the second is installed -> Ready.
            let mut dup = sample_terminal(Some(TerminalKind::Alacritty));
            let mut second = dup.terminals[0].clone();
            dup.terminals[0].installed = false;
            second.installed = true;
            second.display_name = "Alacritty\u{202E} Custom".to_string();
            dup.terminals.push(second);
            let dup_item = evaluate_terminal_check(&dup, loc);
            assert_eq!(dup_item.status, OnboardingCheckStatus::Ready);
            assert!(dup_item.detail_is_user_content);
            // NOTE: display_name is interpolated verbatim; relies on .nd-user-content styling.
            assert!(dup_item.detail.contains("Alacritty\u{202E} Custom"));
        }
    }

    #[test]
    fn deprecated_packages_check_boundaries_and_saturation() {
        for loc in UiLocale::ALL {
            // Offline with 0 foreign packages uses short Offline copy.
            let off_zero = evaluate_deprecated_packages_check(&sample_deprecated(false, 0, 0), loc);
            assert_eq!(off_zero.status, OnboardingCheckStatus::Offline);
            assert_eq!(off_zero.detail, tr(loc, "离线未核验", "Offline"));
            validate_single_language_copy(loc, &off_zero.detail).unwrap();

            // Offline with usize::MAX foreign packages formats without overflow.
            let off_max = evaluate_deprecated_packages_check(&sample_deprecated(false, usize::MAX, 0), loc);
            assert_eq!(off_max.status, OnboardingCheckStatus::Offline);
            assert!(off_max.detail.contains(&usize::MAX.to_string()));
            validate_single_language_copy(loc, &off_max.detail).unwrap();

            // Offline takes precedence even if flagged is non-empty.
            let off_flagged = evaluate_deprecated_packages_check(&sample_deprecated(false, 5, 2), loc);
            assert_eq!(off_flagged.status, OnboardingCheckStatus::Offline);

            // Online with 0 foreign packages is Ready with dedicated copy.
            let ready_zero = evaluate_deprecated_packages_check(&sample_deprecated(true, 0, 0), loc);
            assert_eq!(ready_zero.status, OnboardingCheckStatus::Ready);
            validate_single_language_copy(loc, &ready_zero.detail).unwrap();

            // Online with usize::MAX foreign packages and 0 flagged formats without overflow.
            let ready_max = evaluate_deprecated_packages_check(&sample_deprecated(true, usize::MAX, 0), loc);
            assert_eq!(ready_max.status, OnboardingCheckStatus::Ready);
            assert!(ready_max.detail.contains(&usize::MAX.to_string()));
            validate_single_language_copy(loc, &ready_max.detail).unwrap();

            // Online inconsistent report (total_foreign=0, flagged=1) still surfaces NeedsSetup.
            let inconsistent = evaluate_deprecated_packages_check(&sample_deprecated(true, 0, 1), loc);
            assert_eq!(inconsistent.status, OnboardingCheckStatus::NeedsSetup);
            assert!(inconsistent.detail.contains('1'));
            validate_single_language_copy(loc, &inconsistent.detail).unwrap();
        }
    }

    #[test]
    fn summarize_onboarding_handles_mixed_states_and_non_five_lengths() {
        let mk = |status| OnboardingCheckItem {
            id: OnboardingCheckId::AurHelper,
            status,
            title: "t",
            detail: String::new(),
            detail_is_user_content: false,
            action_label: "a",
            target: (StudioTab::Home, "home"),
        };

        for loc in UiLocale::ALL {
            for st in [
                OnboardingCheckStatus::Checking,
                OnboardingCheckStatus::Ready,
                OnboardingCheckStatus::NeedsSetup,
                OnboardingCheckStatus::Offline,
            ] {
                let (_kind, txt) = status_badge_copy(st, loc);
                validate_single_language_copy(loc, txt).unwrap();
            }

            // All 5 checking -> Neutral "Checking".
            let all_chk = summarize_onboarding(&vec![mk(OnboardingCheckStatus::Checking); 5], loc);
            assert!(!all_chk.all_ready);
            assert_eq!(all_chk.checking_count, 5);
            assert_eq!(all_chk.badge_kind, BadgeKind::Neutral);
            assert_eq!(all_chk.badge_text, tr(loc, "检查中", "Checking"));

            // All 5 offline -> Neutral "Ready 0/5".
            let all_off = summarize_onboarding(&vec![mk(OnboardingCheckStatus::Offline); 5], loc);
            assert_eq!(all_off.badge_kind, BadgeKind::Neutral);
            assert_eq!(all_off.ready_count, 0);
            assert_eq!(all_off.offline_count, 5);
            assert!(all_off.badge_text.contains("0/5"));
            validate_single_language_copy(loc, &all_off.badge_text).unwrap();

            // Mixed Ready=3, Offline=1, Checking=1 -> still Neutral Checking.
            let mix_wait = summarize_onboarding(
                &[
                    mk(OnboardingCheckStatus::Ready),
                    mk(OnboardingCheckStatus::Ready),
                    mk(OnboardingCheckStatus::Ready),
                    mk(OnboardingCheckStatus::Offline),
                    mk(OnboardingCheckStatus::Checking),
                ],
                loc,
            );
            assert_eq!(mix_wait.badge_kind, BadgeKind::Neutral);
            assert_eq!(mix_wait.badge_text, tr(loc, "检查中", "Checking"));

            // NeedsSetup takes precedence over Checking.
            let mix_warn = summarize_onboarding(
                &[
                    mk(OnboardingCheckStatus::NeedsSetup),
                    mk(OnboardingCheckStatus::Checking),
                    mk(OnboardingCheckStatus::Checking),
                    mk(OnboardingCheckStatus::Checking),
                    mk(OnboardingCheckStatus::Checking),
                ],
                loc,
            );
            assert_eq!(mix_warn.badge_kind, BadgeKind::Warn);
            assert_eq!(mix_warn.needs_setup_count, 1);
            assert!(mix_warn.badge_text.contains("0/5"));

            // NOTE: Prod bug when items.len() != 5: 6 Ready items yields all_ready=false
            // and falls through to Neutral "Checking" / "Finishing foreign package check…".
            let six_ready = summarize_onboarding(&vec![mk(OnboardingCheckStatus::Ready); 6], loc);
            assert!(!six_ready.all_ready);
            assert_eq!(six_ready.badge_kind, BadgeKind::Neutral);
            assert_eq!(six_ready.badge_text, tr(loc, "检查中", "Checking"));

            // NOTE: Hardcoded "/5" denominator produces "1/5" even when total_count == 2.
            let two_items = summarize_onboarding(
                &[mk(OnboardingCheckStatus::Ready), mk(OnboardingCheckStatus::NeedsSetup)],
                loc,
            );
            assert_eq!(two_items.total_count, 2);
            assert!(two_items.badge_text.contains("1/5"));
        }
    }

