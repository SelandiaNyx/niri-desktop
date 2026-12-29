//! Domain 8 tests covering curated app store, AUR badge, upgrade copy, browser controls,
//! and `DesktopAppIndex` Waydroid isolation and search ranking.

use std::collections::HashSet;
use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, CpuTopologyInfo, CuratedAppCategory, DesktopAppEntry, PackageOpOutcome,
    ProcessEntry, build_aur_package_command, build_polkit_uninstall_packages_args,
    curated_app_store_catalog,
};

use super::super::app_store::{
    filter_curated_apps, format_store_filter_summary, format_store_installed_badge,
};
use super::super::installed_autostart::{
    CpuPresetKind, autostart_status_caption, cpu_preset_label, format_autostart_summary,
    format_browser_summary, format_compact_cpu_pin_badge,
};
use super::super::repo_upgrade::{format_repo_search_summary, format_upgrade_result_banner};
use super::super::shared::{format_aur_badge_text, format_hero_pkg_badge};
use crate::domains::{DesktopAppIndex, score_search_match};

    #[test]
    fn aur_badge_and_terminal_install_command_helpers_work_cleanly() {
        assert_eq!(format_aur_badge_text(Some("paru"), UiLocale::ZhCn), "AUR 助手：paru");
        assert_eq!(format_aur_badge_text(Some("paru"), UiLocale::EnUs), "AUR Helper: paru");
        assert_eq!(format_aur_badge_text(None, UiLocale::ZhCn), "官方仓库 pacman");
        assert_eq!(format_aur_badge_text(None, UiLocale::EnUs), "Official pacman");

        assert!(build_aur_package_command(&[]).is_err());
        assert!(build_polkit_uninstall_packages_args(&[]).is_err());
    }

    #[test]
    fn curated_app_store_catalog_and_filter_pass_strict_single_language_validation() {
        let installed = HashSet::from(["firefox".to_string(), "zed".to_string()]);
        let entries = curated_app_store_catalog(&installed);
        assert!(entries.len() >= 70);

        // Verify original brand names are preserved and Yazi belongs to Files & Office.
        assert_eq!(
            entries.iter().find(|e| e.package_name == "chromium").unwrap().title(true),
            "Chromium"
        );
        assert_eq!(
            entries.iter().find(|e| e.package_name == "gimp").unwrap().title(true),
            "GIMP"
        );
        let yazi = entries.iter().find(|e| e.package_name == "yazi").unwrap();
        assert_eq!(yazi.category, CuratedAppCategory::FilesOffice);
        assert_eq!(yazi.title(true), "Yazi");

        for loc in UiLocale::ALL {
            let badge = format_store_installed_badge(2, entries.len(), loc);
            validate_single_language_copy(loc, &badge)
                .unwrap_or_else(|e| panic!("store badge {badge:?} ({loc}) -> {e}"));
            let sum = format_store_filter_summary(entries.len(), entries.len(), loc);
            validate_single_language_copy(loc, &sum)
                .unwrap_or_else(|e| panic!("store summary {sum:?} ({loc}) -> {e}"));

            for cat in CuratedAppCategory::ALL {
                let lbl = cat.label(loc.is_zh());
                validate_single_language_copy(loc, lbl)
                    .unwrap_or_else(|e| panic!("category {cat:?} ({loc}) {lbl:?} -> {e}"));
            }

            for entry in &entries {
                let title = entry.title(loc.is_zh());
                let desc = entry.desc(loc.is_zh());
                assert!(
                    !title.trim().is_empty(),
                    "curated title must not be empty for {}",
                    entry.package_name
                );
                // Descriptions beneath the brand title MUST stay strictly single-language.
                validate_single_language_copy(loc, desc)
                    .unwrap_or_else(|e| panic!("curated desc {} ({loc}) {desc:?} -> {e}", entry.package_name));
            }
        }

        let dev_only = filter_curated_apps(
            &entries,
            Some(CuratedAppCategory::DevProductivity),
            "",
            UiLocale::ZhCn,
        );
        assert!(!dev_only.is_empty());
        assert!(dev_only
            .iter()
            .all(|e| e.category == CuratedAppCategory::DevProductivity));

        let firefox_hits = filter_curated_apps(&entries, None, "firefox", UiLocale::EnUs);
        assert_eq!(firefox_hits.first().map(|e| e.package_name.as_str()), Some("firefox"));
    }


    #[test]
    fn subtab_and_upgrade_static_copy_pass_strict_single_language_validation() {
        let outcomes = [
            PackageOpOutcome {
                success: true,
                snapshot_created: Some("42".into()),
                summary: "ok".into(),
                output_tail: String::new(),
            },
            PackageOpOutcome {
                success: true,
                snapshot_created: None,
                summary: "ok".into(),
                output_tail: String::new(),
            },
            PackageOpOutcome {
                success: false,
                snapshot_created: Some("43".into()),
                summary: "err".into(),
                output_tail: String::new(),
            },
            PackageOpOutcome {
                success: false,
                snapshot_created: None,
                summary: "err".into(),
                output_tail: String::new(),
            },
        ];

        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "精选软件商店", "App Store"),
                tr(loc, "仓库与滚更", "Repos & Upgrade"),
                tr(loc, "已装软件与自启", "Installed & Autostart"),
                tr(loc, "防火墙与端口", "Firewall & Ports"),
                tr(loc, "容器与虚拟化", "Containers & Virt"),
                tr(loc, "一键安装", "Install"),
                tr(loc, "卸载", "Uninstall"),
                tr(loc, "安全全系统更新", "Safe System Upgrade"),
                tr(loc, "更新前自动创建 Snapper 快照", "Create Snapper snapshot before upgrade"),
                tr(loc, "包含 AUR", "Include AUR"),
                tr(loc, "搜索软件源", "Search Repos"),
                tr(loc, "添加规则", "Add Rule"),
                tr(loc, "允许", "Allow"),
                tr(loc, "拒绝", "Deny"),
                tr(loc, "公网监听", "Public"),
                tr(loc, "仅本机", "Loopback"),
                tr(loc, "需 AUR 助手", "Needs AUR Helper"),
                tr(loc, "终端安装", "Install in Terminal"),
            ] {
                validate_single_language_copy(loc, s)
                    .unwrap_or_else(|e| panic!("invalid copy ({loc}): {s:?} -> {e}"));
            }

            validate_single_language_copy(loc, &format_hero_pkg_badge(1024, loc)).unwrap();
            validate_single_language_copy(loc, &format_repo_search_summary(12, true, loc))
                .unwrap();
            validate_single_language_copy(loc, &format_repo_search_summary(5, false, loc))
                .unwrap();
            for o in &outcomes {
                validate_single_language_copy(loc, &format_upgrade_result_banner(o, loc)).unwrap();
            }
        }
    }

    #[test]
    fn browser_summary_and_unified_control_copy_pass_strict_single_language_validation() {
        let topo = CpuTopologyInfo {
            model_name: "Test CPU".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2],
            e_core_ids: vec![4, 5],
            ht_thread_ids: vec![1, 3],
            all_online_ids: vec![0, 1, 2, 3, 4, 5],
            is_hybrid: true,
            has_smt: true,
        };
        let sample_autostart_sys = AutostartEntry {
            desktop_id: "foo.desktop".into(),
            name: "Foo".into(),
            comment: String::new(),
            icon: None,
            exec: "foo".into(),
            enabled: true,
            is_system_provided: true,
            restriction: None,
            review: None,
            can_undo: false,
            user_override_path: None,
            source_path: PathBuf::from("/etc/xdg/autostart/foo.desktop"),
        };

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for is_apps in [true, false] {
                let s = format_browser_summary(0..42, 42, 120, is_apps, loc);
                assert!(
                    validate_single_language_copy(loc, &s).is_ok(),
                    "invalid browser summary ({loc:?}): {s}"
                );
            }
            let auto_sum = format_autostart_summary(0..5, 5, 3, 7, loc);
            assert!(
                validate_single_language_copy(loc, &auto_sum).is_ok(),
                "invalid autostart summary ({loc:?}): {auto_sum}"
            );
            for kind in [
                CpuPresetKind::Auto,
                CpuPresetKind::PCores,
                CpuPresetKind::ECores,
                CpuPresetKind::Physical,
            ] {
                let lbl = cpu_preset_label(kind, loc);
                assert!(
                    validate_single_language_copy(loc, lbl).is_ok(),
                    "invalid preset label ({loc:?}): {lbl}"
                );
            }
            for sample_cpus in [&[0, 2][..], &[4, 5][..], &[0, 2, 4, 5][..], &[0][..]] {
                let badge = format_compact_cpu_pin_badge(sample_cpus, &topo, loc);
                assert!(
                    validate_single_language_copy(loc, &badge).is_ok(),
                    "invalid cpu badge ({loc:?}): {badge}"
                );
            }
            for e in [None, Some(&sample_autostart_sys)] {
                let cap = autostart_status_caption(e, loc);
                assert!(
                    validate_single_language_copy(loc, cap).is_ok(),
                    "invalid autostart caption ({loc:?}): {cap}"
                );
            }
            for s in [
                tr(loc, "开机自启", "Autostart"),
                tr(loc, "系统自启", "System"),
                tr(loc, "用户自启", "User"),
                tr(loc, "控制", "Manage"),
                tr(loc, "显卡运行策略", "GPU Routing Policy"),
                tr(loc, "CPU 核心绑定", "CPU Core Affinity"),
                tr(loc, "清理孤立依赖", "Clean Orphans"),
                tr(loc, "清理软件缓存", "Clean Cache"),
                tr(loc, "启用防火墙", "Enable Firewall"),
                tr(loc, "停用防火墙", "Disable Firewall"),
                tr(
                    loc,
                    "未检测到 UFW 或 firewalld 防火墙组件。",
                    "Neither UFW nor firewalld is installed.",
                ),
            ] {
                assert!(
                    validate_single_language_copy(loc, s).is_ok(),
                    "invalid static copy ({loc:?}): {s}"
                );
            }
        }
    }

    #[test]
    fn desktop_app_index_isolates_waydroid_subapps_and_ranks_search_accurately() {
        let apps = vec![
            DesktopAppEntry {
                desktop_id: "waydroid.com.android.chrome.desktop".into(),
                desktop_path: PathBuf::from(
                    "/home/user/.local/share/applications/waydroid.com.android.chrome.desktop",
                ),
                name_en: "Chrome".into(),
                name_zh: None,
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("/home/user/.local/share/waydroid/data/icons/com.android.chrome.png".into()),
                exec_raw: "waydroid app launch com.android.chrome".into(),
                exec_argv: vec![
                    "waydroid".into(),
                    "app".into(),
                    "launch".into(),
                    "com.android.chrome".into(),
                ],
                working_dir: None,
                terminal: false,
                categories: vec!["X-WayDroid-App".into()],
                keywords: vec![],
                startup_wm_class: None,
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "waydroid.com.bilibili.azurlane.desktop".into(),
                desktop_path: PathBuf::from(
                    "/home/user/.local/share/applications/waydroid.com.bilibili.azurlane.desktop",
                ),
                name_en: "碧蓝航线".into(),
                name_zh: Some("碧蓝航线".into()),
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("/home/user/.local/share/waydroid/data/icons/com.bilibili.azurlane.png".into()),
                exec_raw: "waydroid app launch com.bilibili.azurlane".into(),
                exec_argv: vec![
                    "waydroid".into(),
                    "app".into(),
                    "launch".into(),
                    "com.bilibili.azurlane".into(),
                ],
                working_dir: None,
                terminal: false,
                categories: vec!["X-WayDroid-App".into()],
                keywords: vec![],
                startup_wm_class: None,
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "Waydroid.desktop".into(),
                desktop_path: PathBuf::from("/usr/share/applications/Waydroid.desktop"),
                name_en: "Waydroid".into(),
                name_zh: None,
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("waydroid".into()),
                exec_raw: "waydroid".into(),
                exec_argv: vec!["waydroid".into()],
                working_dir: None,
                terminal: false,
                categories: vec![],
                keywords: vec![],
                startup_wm_class: None,
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "google-chrome.desktop".into(),
                desktop_path: PathBuf::from("/usr/share/applications/google-chrome.desktop"),
                name_en: "Google Chrome".into(),
                name_zh: Some("谷歌浏览器".into()),
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("google-chrome".into()),
                exec_raw: "/usr/bin/google-chrome-stable %U".into(),
                exec_argv: vec!["/usr/bin/google-chrome-stable".into()],
                working_dir: None,
                terminal: false,
                categories: vec![],
                keywords: vec![],
                startup_wm_class: Some("Google-chrome".into()),
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "Alacritty.desktop".into(),
                desktop_path: PathBuf::from("/usr/share/applications/Alacritty.desktop"),
                name_en: "Alacritty".into(),
                name_zh: None,
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("Alacritty".into()),
                exec_raw: "alacritty".into(),
                exec_argv: vec!["alacritty".into()],
                working_dir: None,
                terminal: false,
                categories: vec![],
                keywords: vec![],
                startup_wm_class: Some("Alacritty".into()),
                prefers_dgpu: false,
            },
        ];

        let idx = DesktopAppIndex::from_apps(&apps);

        let waydroid_py = ProcessEntry {
            target: None,
            pid: 2082,
            ppid: 1,
            name: "python3".into(),
            cmdline: "python3 /usr/bin/waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 39_500,
            pss_kib: None,
            cgroup_path: String::new(),
            uses_drm_gpu: false,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_py, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let waydroid_hal = ProcessEntry {
            target: None,
            pid: 2306,
            ppid: 1,
            name: "health@2.0-serv".into(),
            cmdline: "/vendor/bin/hw/android.hardware.health@2.0-service.waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 5_600,
            pss_kib: None,
            cgroup_path: String::new(),
            uses_drm_gpu: false,
        };
        // A vendor string is not proof of guest membership.
        assert_eq!(idx.resolve_desktop_id_for_process(&waydroid_hal), None);

        let waydroid_composer = ProcessEntry {
            target: None,
            pid: 25375,
            ppid: 1,
            name: "composer@2.1-se".into(),
            cmdline: "/vendor/bin/hw/android.hardware.graphics.composer@2.1-service --desktop_file_hint=Waydroid.desktop".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 8_000,
            pss_kib: None,
            cgroup_path: String::new(),
            uses_drm_gpu: true,
        };
        // Command-line hints cannot choose another process's launcher.
        assert_eq!(idx.resolve_desktop_id_for_process(&waydroid_composer), None);

        let azurlane_proc = ProcessEntry {
            target: None,
            pid: 9999,
            ppid: 1,
            name: "azurlane".into(),
            cmdline: "com.bilibili.azurlane".into(),
            uid: 10120,
            owned_by_current_user: false,
            cpu_percent: 12.0,
            rss_kib: 900_000,
            pss_kib: None,
            cgroup_path: "/lxc.payload.waydroid".into(),
            uses_drm_gpu: true,
        };
        assert_eq!(
            idx.resolve_for_process(&azurlane_proc, UiLocale::ZhCn),
            (
                Some("/home/user/.local/share/waydroid/data/icons/com.bilibili.azurlane.png".into()),
                Some("碧蓝航线".into())
            )
        );

        let rg_proc = ProcessEntry {
            target: None,
            pid: 48176,
            ppid: 1,
            name: "rg".into(),
            cmdline: "rg -i waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.1,
            rss_kib: 4_000,
            pss_kib: None,
            cgroup_path: String::new(),
            uses_drm_gpu: false,
        };
        assert_eq!(idx.resolve_for_process(&rg_proc, UiLocale::ZhCn).1, None);

        let chrome_proc = ProcessEntry {
            target: None,
            pid: 1234,
            ppid: 1,
            name: "chrome".into(),
            cmdline: "/opt/google/chrome/chrome --type=renderer".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 3.2,
            rss_kib: 512_000,
            pss_kib: None,
            cgroup_path: String::new(),
            uses_drm_gpu: true,
        };
        assert_eq!(
            idx.resolve_for_process(&chrome_proc, UiLocale::ZhCn),
            (Some("google-chrome".into()), Some("谷歌浏览器".into()))
        );

        assert_eq!(idx.resolve_icon_for_package("waydroid"), "waydroid");
        assert_eq!(idx.resolve_icon_for_package("google-chrome"), "google-chrome");
        assert_eq!(idx.resolve_icon_for_package("alacritty"), "Alacritty");
        assert_eq!(
            idx.resolve_icon_for_package("libdrm"),
            "application-x-sharedlib-symbolic"
        );

        let s_exact = score_search_match("git", &["git"], &["fast version control"]).unwrap();
        let s_prefix = score_search_match("git", &["git-lfs"], &["large file storage"]).unwrap();
        let s_sub = score_search_match("git", &["lazygit"], &["terminal UI"]).unwrap();
        let s_desc = score_search_match("git", &["delta"], &["syntax-highlighting pager for git"]).unwrap();
        assert!(s_exact > s_prefix && s_prefix > s_sub && s_sub > s_desc);
        assert!(score_search_match("waydroid health", &["Waydroid", "health@2.0-serv"], &["/vendor/bin/hw/android.hardware.health@2.0-service.waydroid"]).is_some());
        assert!(score_search_match("waydroid firefox", &["Waydroid"], &["/usr/bin/waydroid"]).is_none());
    }
