//! Domain 8 — 5-Sub-Tab App Store, Safe System Upgrade, Installed Software & Port Firewall
//! Workspace (`StudioTab::PackagesSecurity`):
//! - Sub-tab `"store"` (`app_store.rs`): Curated Everyday GUI App Store (`"pkg-app-store"`)
//! - Sub-tab `"repo"` (`repo_upgrade.rs`): One-Click Snapper + `pacman -Syu` Upgrade & Live
//!   Arch/AUR Search (`"pkg-repo-search"`) + Package Summary & Maintenance (`"pkg-inventory"`)
//! - Sub-tab `"installed"` (`installed_autostart.rs`): Unified Desktop Apps, XDG Autostart,
//!   Per-App GPU/CPU Controls & All Installed Arch Packages (`"pkg-browser"`)
//! - Sub-tab `"firewall"` (`firewall_ports.rs`): Host Firewall Toggle & Security Shield
//!   (`"pkg-security"`) + Live Listening Ports & Visual Firewall Rules (`"pkg-ports-rules"`)
//! - Sub-tab `"containers"` (`containers.rs`): `Docker` / `Podman` / `Waydroid` / `Libvirt`
//!   Polkit Runtime Controls (`"pkg-containers"`)
//!
//! - **Does NOT own**: `domains/mod.rs`, `search_jump.rs`, `window.rs`, or `selandia-sys`.
//! - **Fault isolation**: Each sub-tab owns its own `gtk4::ScrolledWindow` created via
//!   `create_domain_scroller()` and registers every card through `coord.register_card_in_subtab`,
//!   while cross-card sync hooks never block or panic if an adjacent sub-tab hasn't mounted.

mod app_store;
mod containers;
mod firewall_ports;
mod installed_autostart;
mod repo_upgrade;
mod shared;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_sys::{
    detect_cpu_topology, probe_curated_app_store, scan_autostart_entries_for_locale,
};

use self::app_store::build_app_store_card;
use self::containers::build_containers_card;
use self::firewall_ports::{build_ports_rules_card, build_security_card};
use self::installed_autostart::build_installed_browser_card;
use self::repo_upgrade::{build_inventory_card, build_repo_search_card};
use self::shared::{AppControlShared, DomainSyncHooks, format_hero_pkg_badge};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, SubtabSpec, build_domain_hero, build_subtab_workspace,
    create_domain_scroller,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_packages_security_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let hero_badge_txt = format_hero_pkg_badge(initial.arch_packages.installed_count, loc);
    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "软件商店、滚更、容器与安全", "APP STORE, UPGRADE, CONTAINERS & SECURITY"),
        tr(loc, "软件与安全", "Packages & Security"),
        tr(
            loc,
            "精选软件商店一键装卸、快照护航全系统更新、自启与显卡 CPU 策略、监听端口审计及容器引擎控制。",
            "Curated GUI app store, Snapper-guarded system upgrades, autostart and GPU/CPU policies, port firewall rules, and containers.",
        ),
        &hero_badge_txt,
    );
    hero.set_margin_top(16);
    hero.set_margin_start(20);
    hero.set_margin_end(20);
    outer_box.append(&hero);

    let cpu_topo = if initial.cpu_topology.all_online_ids.is_empty() {
        detect_cpu_topology()
    } else {
        initial.cpu_topology.clone()
    };

    let shared = AppControlShared {
        desktop_apps: Rc::new(RefCell::new(initial.desktop_apps.clone())),
        app_index: Rc::new(RefCell::new(DesktopAppIndex::from_apps(&initial.desktop_apps))),
        installed_pkgs: Rc::new(RefCell::new(
            initial.arch_packages.installed_packages.clone(),
        )),
        orphan_pkgs: Rc::new(RefCell::new(initial.arch_packages.orphan_packages.clone())),
        autostart_entries: Rc::new(RefCell::new(scan_autostart_entries_for_locale(
            loc.as_code(),
        ))),
        gpu_prefs: Rc::new(RefCell::new(initial.gpu_app_prefs.clone())),
        cpu_prefs: Rc::new(RefCell::new(initial.cpu_affinity_prefs.clone())),
        cpu_topo: Rc::new(cpu_topo),
        curated_entries: Rc::new(RefCell::new(probe_curated_app_store())),
        pkg_op_busy: Rc::new(Cell::new(false)),
        aur_helper: Rc::new(RefCell::new(initial.arch_packages.aur_helper.clone())),
    };
    let hooks = DomainSyncHooks::new(hero_badge);

    // Build 5 independent ScrolledWindow sub-tab pages
    let (store_scroller, store_page) = create_domain_scroller();
    let (repo_scroller, repo_page) = create_domain_scroller();
    let (installed_scroller, installed_page) = create_domain_scroller();
    let (firewall_scroller, firewall_page) = create_domain_scroller();
    let (containers_scroller, containers_page) = create_domain_scroller();

    let subtabs: [SubtabSpec<'_>; 5] = [
        (
            "store",
            tr(loc, "精选软件商店", "App Store"),
            "system-software-install-symbolic",
            store_scroller.clone().upcast(),
        ),
        (
            "repo",
            tr(loc, "仓库与滚更", "Repos & Upgrade"),
            "software-update-available-symbolic",
            repo_scroller.clone().upcast(),
        ),
        (
            "installed",
            tr(loc, "已装软件与自启", "Installed & Autostart"),
            "view-app-grid-symbolic",
            installed_scroller.clone().upcast(),
        ),
        (
            "firewall",
            tr(loc, "防火墙与端口", "Firewall & Ports"),
            "security-high-symbolic",
            firewall_scroller.clone().upcast(),
        ),
        (
            "containers",
            tr(loc, "容器与虚拟化", "Containers & Virt"),
            "computer-symbolic",
            containers_scroller.clone().upcast(),
        ),
    ];

    let pane = build_subtab_workspace(&subtabs);
    if let Some(bar) = pane.container.first_child() {
        bar.set_margin_start(20);
        bar.set_margin_end(20);
    }
    outer_box.append(&pane.container);

    // Sub-tab 1: "store" -> "pkg-app-store"
    let store_card = build_app_store_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-app-store",
        &pane.switch_to,
        "store",
        &store_scroller,
        &store_card,
    );
    store_page.append(&store_card);

    // Sub-tab 2: "repo" -> "pkg-repo-search" + "pkg-inventory"
    let repo_search_card = build_repo_search_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-repo-search",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &repo_search_card,
    );
    repo_page.append(&repo_search_card);

    let inv_card = build_inventory_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-inventory",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &inv_card,
    );
    repo_page.append(&inv_card);

    // Sub-tab 3: "installed" -> "pkg-browser"
    let browser_card = build_installed_browser_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-browser",
        &pane.switch_to,
        "installed",
        &installed_scroller,
        &browser_card,
    );
    installed_page.append(&browser_card);

    // Sub-tab 4: "firewall" -> "pkg-security" + "pkg-ports-rules"
    let sec_card = build_security_card(runtime, initial, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-security",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &sec_card,
    );
    firewall_page.append(&sec_card);

    let ports_card = build_ports_rules_card(runtime, coord, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-ports-rules",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &ports_card,
    );
    firewall_page.append(&ports_card);

    // Sub-tab 5: "containers" -> "pkg-containers"
    let virt_card = build_containers_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "pkg-containers",
        &pane.switch_to,
        "containers",
        &containers_scroller,
        &virt_card,
    );
    containers_page.append(&virt_card);

    outer_scroller
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use selandia_design::{tr, validate_single_language_copy};
    use selandia_ipc::UiLocale;
    use selandia_sys::{
        AutostartEntry, CpuTopologyInfo, CuratedAppCategory, DesktopAppEntry, FirewallBackendKind,
        ListeningPortInfo, PackageOpOutcome, ProcessEntry, build_terminal_install_command,
        build_terminal_uninstall_command, curated_app_store_catalog,
    };

    use super::app_store::{
        filter_curated_apps, format_store_filter_summary, format_store_installed_badge,
    };
    use super::firewall_ports::{
        FirewallPortInputError, firewall_backend_badge_text, format_listening_endpoint,
        format_ports_exposure_badges, format_process_owner, parse_firewall_port_input,
        sort_listening_ports,
    };
    use super::installed_autostart::{
        CpuPresetKind, autostart_status_caption, cpu_preset_label, format_autostart_summary,
        format_browser_summary, format_compact_cpu_pin_badge,
    };
    use super::repo_upgrade::{format_repo_search_summary, format_upgrade_result_banner};
    use super::shared::{format_aur_badge_text, format_hero_pkg_badge};
    use crate::domains::{DesktopAppIndex, score_search_match};

    #[test]
    fn aur_badge_and_terminal_install_command_helpers_work_cleanly() {
        assert_eq!(format_aur_badge_text(Some("paru"), UiLocale::ZhCn), "AUR 助手：paru");
        assert_eq!(format_aur_badge_text(Some("paru"), UiLocale::EnUs), "AUR Helper: paru");
        assert_eq!(format_aur_badge_text(None, UiLocale::ZhCn), "官方仓库 pacman");
        assert_eq!(format_aur_badge_text(None, UiLocale::EnUs), "Official pacman");

        assert!(build_terminal_install_command(&[], false).is_err());
        assert!(build_terminal_uninstall_command(&[]).is_err());
    }

    #[test]
    fn curated_app_store_catalog_and_filter_pass_strict_single_language_validation() {
        let installed = HashSet::from(["firefox".to_string(), "zed".to_string()]);
        let entries = curated_app_store_catalog(&installed);
        assert!(entries.len() >= 28);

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
                validate_single_language_copy(loc, title)
                    .unwrap_or_else(|e| panic!("curated title {} ({loc}) {title:?} -> {e}", entry.package_name));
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
    fn firewall_port_input_parser_and_listening_port_helpers_handle_edge_cases() {
        assert_eq!(parse_firewall_port_input("8080"), Ok(8080));
        assert_eq!(parse_firewall_port_input("  443 "), Ok(443));
        assert_eq!(parse_firewall_port_input("65535"), Ok(65535));
        assert_eq!(parse_firewall_port_input(""), Err(FirewallPortInputError::Empty));
        assert_eq!(
            parse_firewall_port_input("8000:8010"),
            Err(FirewallPortInputError::RangeNotSupported)
        );
        assert_eq!(
            parse_firewall_port_input("8000-8010"),
            Err(FirewallPortInputError::RangeNotSupported)
        );
        assert_eq!(
            parse_firewall_port_input("0"),
            Err(FirewallPortInputError::OutOfRange)
        );
        assert_eq!(
            parse_firewall_port_input("70000"),
            Err(FirewallPortInputError::OutOfRange)
        );
        assert_eq!(
            parse_firewall_port_input("http"),
            Err(FirewallPortInputError::InvalidSyntax)
        );

        for loc in UiLocale::ALL {
            for err in [
                FirewallPortInputError::Empty,
                FirewallPortInputError::RangeNotSupported,
                FirewallPortInputError::OutOfRange,
                FirewallPortInputError::InvalidSyntax,
            ] {
                validate_single_language_copy(loc, err.localized_message(loc)).unwrap();
            }
            for bk in [
                FirewallBackendKind::Ufw,
                FirewallBackendKind::Firewalld,
                FirewallBackendKind::None,
            ] {
                validate_single_language_copy(loc, firewall_backend_badge_text(bk, loc)).unwrap();
            }
            let (p_txt, l_txt) = format_ports_exposure_badges(2, 5, loc);
            validate_single_language_copy(loc, &p_txt).unwrap();
            validate_single_language_copy(loc, &l_txt).unwrap();
        }

        let mut ports = vec![
            ListeningPortInfo {
                proto: "tcp".into(),
                local_addr: "127.0.0.1".into(),
                port: 631,
                process_name: String::new(),
                pid: None,
                is_public_bind: false,
            },
            ListeningPortInfo {
                proto: "udp".into(),
                local_addr: "*".into(),
                port: 5353,
                process_name: "avahi-daemon".into(),
                pid: Some(412),
                is_public_bind: true,
            },
            ListeningPortInfo {
                proto: "tcp".into(),
                local_addr: "[::]".into(),
                port: 22,
                process_name: "sshd".into(),
                pid: Some(108),
                is_public_bind: true,
            },
        ];
        sort_listening_ports(&mut ports);
        assert_eq!(ports[0].port, 22);
        assert!(ports[0].is_public_bind);
        assert_eq!(ports[1].port, 5353);
        assert_eq!(ports[2].port, 631);
        assert!(!ports[2].is_public_bind);

        assert_eq!(format_listening_endpoint(&ports[0]), "[::]:22");
        assert_eq!(
            format_process_owner(&ports[0], UiLocale::ZhCn),
            ("sshd · PID 108".to_string(), true)
        );
        let (priv_zh, is_user) = format_process_owner(&ports[2], UiLocale::ZhCn);
        assert!(!is_user);
        validate_single_language_copy(UiLocale::ZhCn, &priv_zh).unwrap();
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
            user_override_path: None,
            source_path: PathBuf::from("/etc/xdg/autostart/foo.desktop"),
        };

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for is_apps in [true, false] {
                let s = format_browser_summary(42, 42, 120, is_apps, loc);
                assert!(
                    validate_single_language_copy(loc, &s).is_ok(),
                    "invalid browser summary ({loc:?}): {s}"
                );
            }
            let auto_sum = format_autostart_summary(5, 5, 3, 7, loc);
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
            pid: 2082,
            name: "python3".into(),
            cmdline: "python3 /usr/bin/waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 39_500,
            uses_drm_gpu: false,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_py, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let waydroid_hal = ProcessEntry {
            pid: 2306,
            name: "health@2.0-serv".into(),
            cmdline: "/vendor/bin/hw/android.hardware.health@2.0-service.waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 5_600,
            uses_drm_gpu: false,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_hal, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let waydroid_composer = ProcessEntry {
            pid: 25375,
            name: "composer@2.1-se".into(),
            cmdline: "/vendor/bin/hw/android.hardware.graphics.composer@2.1-service --desktop_file_hint=Waydroid.desktop".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 8_000,
            uses_drm_gpu: true,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_composer, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let azurlane_proc = ProcessEntry {
            pid: 9999,
            name: "azurlane".into(),
            cmdline: "com.bilibili.azurlane".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 12.0,
            rss_kib: 900_000,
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
            pid: 48176,
            name: "rg".into(),
            cmdline: "rg -i waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.1,
            rss_kib: 4_000,
            uses_drm_gpu: false,
        };
        assert_eq!(idx.resolve_for_process(&rg_proc, UiLocale::ZhCn).1, None);

        let chrome_proc = ProcessEntry {
            pid: 1234,
            name: "chrome".into(),
            cmdline: "/opt/google/chrome/chrome --type=renderer".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 3.2,
            rss_kib: 512_000,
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
}
