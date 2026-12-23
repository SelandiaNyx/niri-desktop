//! Domain 8 — 5-Sub-Tab App Store, Safe System Upgrade, Installed Software & Port Firewall
//! Workspace (`StudioTab::PackagesSecurity`):
//! - Sub-tab `"store"` (`app_store.rs`): Curated Everyday GUI App Store (`"pkg-app-store"`)
//! - Sub-tab `"repo"` (`aur_onboarding.rs` + `repo_upgrade.rs` + `deprecated_migration.rs`):
//!   AUR Helper Onboarding & Behavior Configurator (`"pkg-aur-onboarding"`), One-Click Snapper +
//!   `pacman -Syu` Upgrade & Live Arch/AUR Search (`"pkg-repo-search"`), Deprecated / Orphaned /
//!   Out-of-Date Foreign Package Migration (`"pkg-deprecated-migration"`), Package Summary &
//!   Maintenance (`"pkg-inventory"`), and Arch Mirrorlist Speed Benchmarker + Regional Presets
//!   (`"pkg-mirrorlist"`, registered via `register_card_alongside` `"pkg-repo-search"`).
//! - Sub-tab `"installed"` (`installed_autostart.rs` + `flatpak_sandbox.rs`): Unified Desktop
//!   Apps, XDG Autostart, Per-App GPU/CPU Controls & All Installed Arch Packages (`"pkg-browser"`)
//!   + Flatseal-Style Flatpak Apps & Visual Sandbox Permissions (`"pkg-flatpak-sandbox"`)
//! - Sub-tab `"firewall"` (`firewall_ports.rs`): Host Firewall Toggle & Security Shield
//!   (`"pkg-security"`) + Live Listening Ports & Visual Firewall Rules (`"pkg-ports-rules"`)
//! - Sub-tab `"containers"` (`containers.rs`): `Docker` / `Podman` / `Waydroid` / `Libvirt`
//!   Polkit Runtime Controls (`"pkg-containers"`) + Live Containers & Waydroid Apps Launcher
//!   (`"pkg-live-containers"`)
//!
//! - **Does NOT own**: `domains/mod.rs`, `search_jump.rs`, `window.rs`, or `niridesk-sys`.
//! - **Fault isolation & safety**: Each sub-tab owns its own `gtk4::ScrolledWindow` created via
//!   `create_subtab_scroller()` and registers every card through `coord.register_card_in_subtab`
//!   (or `register_card_alongside` for `"pkg-mirrorlist"`). Initial heavy probes (`pacman`,
//!   autostart, CPU fallback, firewall detection) run off the GTK main thread, and cross-card
//!   sync hooks clear themselves on `connect_destroy` so detached tabs never leak.

mod app_store;
mod aur_onboarding;
mod containers;
mod deprecated_migration;
mod firewall_ports;
mod firmware_trust_ui;
mod flatpak_sandbox;
mod installed_autostart;
mod passkey_vault;
mod repo_upgrade;
mod shared;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    detect_cpu_topology, probe_curated_app_store, scan_autostart_entries_for_locale,
};

use self::app_store::build_app_store_card;
use self::aur_onboarding::build_aur_onboarding_card;
use self::containers::{build_containers_card, build_live_containers_card};
use self::deprecated_migration::build_deprecated_migration_card;
use self::firewall_ports::{build_ports_rules_card, build_security_card};
use self::firmware_trust_ui::build_firmware_trust_card;
use self::flatpak_sandbox::build_flatpak_sandbox_card;
use self::installed_autostart::build_installed_browser_card;
use self::passkey_vault::build_passkey_vault_card;
use self::repo_upgrade::{build_inventory_card, build_repo_search_card};
use self::shared::{AppControlShared, DomainSyncHooks, format_hero_pkg_badge};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_packages_security_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let hero_badge_txt = format_hero_pkg_badge(initial.arch_packages.installed_count, loc);

    // Build 5 independent ScrolledWindow sub-tab pages inside unified Context Bar frame
    let (store_scroller, store_page) = create_subtab_scroller();
    let (repo_scroller, repo_page) = create_subtab_scroller();
    let (installed_scroller, installed_page) = create_subtab_scroller();
    let (firewall_scroller, firewall_page) = create_subtab_scroller();
    let (containers_scroller, containers_page) = create_subtab_scroller();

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

    let frame = build_domain_frame(&hero_badge_txt, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;

    let need_cpu_probe = initial.cpu_topology.all_online_ids.is_empty();
    let shared = AppControlShared {
        desktop_apps: Rc::new(RefCell::new(initial.desktop_apps.clone())),
        app_index: Rc::new(RefCell::new(DesktopAppIndex::from_apps(&initial.desktop_apps))),
        installed_pkgs: Rc::new(RefCell::new(
            initial.arch_packages.installed_packages.clone(),
        )),
        orphan_pkgs: Rc::new(RefCell::new(initial.arch_packages.orphan_packages.clone())),
        autostart_entries: Rc::new(RefCell::new(Vec::new())),
        gpu_prefs: Rc::new(RefCell::new(initial.gpu_app_prefs.clone())),
        cpu_prefs: Rc::new(RefCell::new(initial.cpu_affinity_prefs.clone())),
        cpu_topo: Rc::new(RefCell::new(initial.cpu_topology.clone())),
        curated_entries: Rc::new(RefCell::new(Vec::new())),
        curated_loaded: Rc::new(Cell::new(false)),
        pkg_op_busy: Rc::new(Cell::new(false)),
        aur_helper: Rc::new(RefCell::new(initial.arch_packages.aur_helper.clone())),
    };
    let hooks = DomainSyncHooks::new(hero_badge);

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

    // Sub-tab 2: "repo" -> "pkg-aur-onboarding" -> "pkg-repo-search" -> "pkg-deprecated-migration" -> "pkg-inventory" + "pkg-mirrorlist"
    let aur_onboarding_card = build_aur_onboarding_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-aur-onboarding",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &aur_onboarding_card,
    );
    repo_page.append(&aur_onboarding_card);

    let repo_search_card = build_repo_search_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-repo-search",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &repo_search_card,
    );
    repo_page.append(&repo_search_card);

    let deprecated_migration_card =
        build_deprecated_migration_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-deprecated-migration",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &deprecated_migration_card,
    );
    repo_page.append(&deprecated_migration_card);

    let inv_card = build_inventory_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-inventory",
        &pane.switch_to,
        "repo",
        &repo_scroller,
        &inv_card,
    );
    repo_page.append(&inv_card);

    // Sub-tab 3: "installed" -> "pkg-browser" + "pkg-flatpak-sandbox"
    let browser_card = build_installed_browser_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-browser",
        &pane.switch_to,
        "installed",
        &installed_scroller,
        &browser_card,
    );
    installed_page.append(&browser_card);

    let flatpak_card = build_flatpak_sandbox_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-flatpak-sandbox",
        &pane.switch_to,
        "installed",
        &installed_scroller,
        &flatpak_card,
    );
    installed_page.append(&flatpak_card);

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

    let ports_card = build_ports_rules_card(runtime, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-ports-rules",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &ports_card,
    );
    firewall_page.append(&ports_card);

    let passkey_card = build_passkey_vault_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "pkg-passkey-vault",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &passkey_card,
    );
    firewall_page.append(&passkey_card);

    let firmware_card = build_firmware_trust_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "pkg-firmware-trust",
        &pane.switch_to,
        "firewall",
        &firewall_scroller,
        &firmware_card,
    );
    firewall_page.append(&firmware_card);

    // Sub-tab 5: "containers" -> "pkg-containers" + "pkg-live-containers"
    let virt_card = build_containers_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-containers",
        &pane.switch_to,
        "containers",
        &containers_scroller,
        &virt_card,
    );
    containers_page.append(&virt_card);

    let live_virt_card = build_live_containers_card(runtime, initial, coord, &shared, &hooks, loc);
    coord.register_card_in_subtab(
        "pkg-live-containers",
        &pane.switch_to,
        "containers",
        &containers_scroller,
        &live_virt_card,
    );
    containers_page.append(&live_virt_card);

    // Hydrate pacman curated store, XDG autostart entries, and fallback CPU topology off the GTK
    // main thread so switching into Domain 8 never stalls UI rendering.
    {
        let shared_init = shared;
        let hooks_init = hooks;
        let loc_code = loc.as_code().to_string();
        coord.spawn_scoped(
            runtime,
            async move {
                let (curated_res, auto_res, cpu_res) = tokio::join!(
                    tokio::task::spawn_blocking(probe_curated_app_store),
                    tokio::task::spawn_blocking(move || {
                        scan_autostart_entries_for_locale(&loc_code)
                    }),
                    async move {
                        if need_cpu_probe {
                            tokio::task::spawn_blocking(detect_cpu_topology).await.ok()
                        } else {
                            None
                        }
                    },
                );
                (curated_res.ok(), auto_res.ok(), cpu_res)
            },
            move |(curated_opt, auto_opt, cpu_opt)| {
                if let Some(curated) = curated_opt {
                    *shared_init.curated_entries.borrow_mut() = curated;
                }
                shared_init.curated_loaded.set(true);
                if let Some(entries) = auto_opt {
                    *shared_init.autostart_entries.borrow_mut() = entries;
                }
                if let Some(topo) = cpu_opt {
                    *shared_init.cpu_topo.borrow_mut() = topo;
                }
                hooks_init.trigger_store();
                hooks_init.trigger_browser();
            },
        );
    }

    outer_scroller
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use niridesk_design::{tr, validate_single_language_copy};
    use niridesk_ipc::UiLocale;
    use niridesk_sys::{
        AutostartEntry, ContainerRuntime, ContainerState, CpuTopologyInfo, CuratedAppCategory,
        DesktopAppEntry, FirewallBackendKind, FlatpakAppInfo, FlatpakAppsReport,
        FlatpakPermission, FlatpakScope, ListeningPortInfo, LiveContainerInfo,
        PackageOpOutcome, ProcessEntry, WaydroidAppInfo, build_terminal_install_command,
        build_terminal_uninstall_command, curated_app_store_catalog,
    };

    use super::app_store::{
        filter_curated_apps, format_store_filter_summary, format_store_installed_badge,
    };
    use super::containers::{
        filter_waydroid_apps, format_container_state_label, format_live_containers_badge,
        format_waydroid_count_badge, short_container_id,
    };
    use super::firewall_ports::{
        FirewallPortInputError, FirewallRuleDeleteKind, classify_firewall_rule_delete,
        firewall_backend_badge_text, format_listening_endpoint, format_ports_exposure_badges,
        format_process_owner, parse_firewall_port_input, sort_listening_ports,
    };
    use super::flatpak_sandbox::{
        filter_flatpak_apps, flatpak_permission_meta, format_flatpak_count_badge,
        format_flatpak_scope_label,
    };
    use super::installed_autostart::{
        CpuPresetKind, autostart_status_caption, build_cpu_presets_for_topology, cpu_preset_label,
        format_autostart_summary, format_browser_summary, format_compact_cpu_pin_badge,
        matching_cpu_preset,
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
        assert_eq!(
            idx.resolve_for_process(&waydroid_hal, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let waydroid_composer = ProcessEntry {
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
        assert_eq!(
            idx.resolve_for_process(&waydroid_composer, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let azurlane_proc = ProcessEntry {
            pid: 9999,
            ppid: 1,
            name: "azurlane".into(),
            cmdline: "com.bilibili.azurlane".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 12.0,
            rss_kib: 900_000,
            pss_kib: None,
            cgroup_path: String::new(),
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

    #[test]
    fn flatpak_sandbox_and_live_containers_copy_and_filters_pass_strict_single_language() {
        let flatpak_apps = vec![
            FlatpakAppInfo {
                app_id: "org.mozilla.firefox".into(),
                name: "Firefox".into(),
                version: "134.0".into(),
                branch: "stable".into(),
                origin: "flathub".into(),
                scope: FlatpakScope::System,
                size: "280 MB".into(),
            },
            FlatpakAppInfo {
                app_id: "com.obsproject.Studio".into(),
                name: "OBS Studio".into(),
                version: "31.0".into(),
                branch: "stable".into(),
                origin: "flathub".into(),
                scope: FlatpakScope::User,
                size: "410 MB".into(),
            },
        ];
        let fp_hits = filter_flatpak_apps(&flatpak_apps, "firefox");
        assert_eq!(fp_hits.len(), 1);
        assert_eq!(fp_hits[0].app_id, "org.mozilla.firefox");

        let containers = vec![
            LiveContainerInfo {
                runtime: ContainerRuntime::Docker,
                id: "550f1bdd6967abcdef".into(),
                name: "alas".into(),
                image: "alas-conda".into(),
                status: "Up 2 hours".into(),
                state: ContainerState::Running,
                state_raw: "running".into(),
                ports: String::new(),
            },
            LiveContainerInfo {
                runtime: ContainerRuntime::Podman,
                id: "1234".into(),
                name: "pg-dev".into(),
                image: "postgres:16".into(),
                status: "Exited (0)".into(),
                state: ContainerState::Exited,
                state_raw: "exited".into(),
                ports: "127.0.0.1:5432->5432/tcp".into(),
            },
        ];
        assert_eq!(short_container_id(&containers[0].id), "550f1bdd6967");
        assert_eq!(short_container_id(&containers[1].id), "1234");

        let wd_apps = vec![
            WaydroidAppInfo {
                name: "碧蓝航线".into(),
                package_name: "com.bilibili.azurlane".into(),
                categories: vec!["android.intent.category.LAUNCHER".into()],
                icon_path: None,
            },
            WaydroidAppInfo {
                name: "MT管理器".into(),
                package_name: "bin.mt.plus".into(),
                categories: vec!["android.intent.category.LAUNCHER".into()],
                icon_path: None,
            },
        ];
        let wd_hits = filter_waydroid_apps(&wd_apps, "azurlane");
        assert_eq!(wd_hits.len(), 1);
        assert_eq!(wd_hits[0].package_name, "com.bilibili.azurlane");

        let absent_rep = FlatpakAppsReport::default();
        let present_rep = FlatpakAppsReport {
            flatpak_installed: true,
            apps: flatpak_apps,
            error: None,
        };

        for loc in UiLocale::ALL {
            for perm in FlatpakPermission::ALL {
                let (_icon, title, desc) = flatpak_permission_meta(perm, loc);
                validate_single_language_copy(loc, title)
                    .unwrap_or_else(|e| panic!("perm title {title:?} ({loc}) -> {e}"));
                validate_single_language_copy(loc, desc)
                    .unwrap_or_else(|e| panic!("perm desc {desc:?} ({loc}) -> {e}"));
            }
            for rep in [&absent_rep, &present_rep] {
                let badge = format_flatpak_count_badge(rep, loc);
                validate_single_language_copy(loc, &badge)
                    .unwrap_or_else(|e| panic!("flatpak badge {badge:?} ({loc}) -> {e}"));
            }
            for sc in [FlatpakScope::User, FlatpakScope::System] {
                validate_single_language_copy(loc, format_flatpak_scope_label(sc, loc)).unwrap();
            }
            for st in [
                ContainerState::Running,
                ContainerState::Paused,
                ContainerState::Exited,
                ContainerState::Other,
            ] {
                let (_, lbl) = format_container_state_label(st, loc);
                validate_single_language_copy(loc, lbl).unwrap();
            }
            validate_single_language_copy(loc, &format_live_containers_badge(&[], loc)).unwrap();
            validate_single_language_copy(loc, &format_live_containers_badge(&containers, loc))
                .unwrap();
            validate_single_language_copy(loc, &format_waydroid_count_badge(12, loc)).unwrap();
        }
    }

    #[test]
    fn non_hybrid_smt_cpu_presets_dedup_and_core_pkg_and_firewalld_delete_guards() {
        // Non-hybrid SMT CPU (e.g. Ryzen 4C/8T) sets p_core_ids == physical_core_ids().
        let smt_cpu = CpuTopologyInfo {
            model_name: "Test SMT CPU".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 1, 2, 3],
            e_core_ids: Vec::new(),
            ht_thread_ids: vec![4, 5, 6, 7],
            all_online_ids: vec![0, 1, 2, 3, 4, 5, 6, 7],
            is_hybrid: false,
            has_smt: true,
        };
        let presets = build_cpu_presets_for_topology(&smt_cpu);
        let kinds: Vec<CpuPresetKind> = presets.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds, vec![CpuPresetKind::Auto, CpuPresetKind::Physical]);
        assert_eq!(
            matching_cpu_preset(Some(&[0, 1, 2, 3]), &smt_cpu),
            Some(CpuPresetKind::Physical)
        );
        assert_eq!(
            format_compact_cpu_pin_badge(&[0, 1, 2, 3], &smt_cpu, UiLocale::EnUs),
            "Physical"
        );

        // Protected core packages must be refused by Package Browser uninstall guard.
        for core in ["linux", "systemd", "pacman", "glibc", "niri"] {
            assert!(
                niridesk_sys::is_protected_core_package(core),
                "{core} must be protected"
            );
        }
        assert!(!niridesk_sys::is_protected_core_package("firefox"));

        // Firewall delete classifier handles UFW numbered rules and firewalld ports/services/ranges.
        let ufw_rule = niridesk_sys::FirewallPortRule {
            rule_num: Some(3),
            target: "22/tcp".into(),
            action: "ALLOW IN".into(),
            from: "Anywhere".into(),
        };
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Ufw, &ufw_rule),
            FirewallRuleDeleteKind::Ufw(3)
        );
        let fwd_port = niridesk_sys::FirewallPortRule {
            rule_num: None,
            target: "8080/tcp".into(),
            action: "ALLOW".into(),
            from: "Anywhere".into(),
        };
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Firewalld, &fwd_port),
            FirewallRuleDeleteKind::Firewalld("8080/tcp".into())
        );
        let fwd_svc = niridesk_sys::FirewallPortRule {
            rule_num: None,
            target: "service:ssh".into(),
            action: "ALLOW".into(),
            from: "default-zone".into(),
        };
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Firewalld, &fwd_svc),
            FirewallRuleDeleteKind::Firewalld("service:ssh".into())
        );
        let fwd_range = niridesk_sys::FirewallPortRule {
            rule_num: None,
            target: "8000-8010/tcp".into(),
            action: "ALLOW".into(),
            from: "Anywhere".into(),
        };
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Firewalld, &fwd_range),
            FirewallRuleDeleteKind::Firewalld("8000-8010/tcp".into())
        );
        let fwd_bad = niridesk_sys::FirewallPortRule {
            rule_num: None,
            target: "bad-target".into(),
            action: "ALLOW".into(),
            from: "Anywhere".into(),
        };
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Firewalld, &fwd_bad),
            FirewallRuleDeleteKind::FirewalldUnsupported
        );
    }

    #[test]
    fn keyring_six_state_summary_copy_and_ok_flag_are_pure_and_accurate() {
        use niridesk_sys::{KeyringAuditReport, KeyringPamStatus, KeyringUnlockState};

        let all_states = [
            KeyringUnlockState::NotInstalled,
            KeyringUnlockState::ServiceInactive,
            KeyringUnlockState::LoginCollectionMissing,
            KeyringUnlockState::Locked,
            KeyringUnlockState::Unlocked,
            KeyringUnlockState::Indeterminate,
        ];
        let pam_variants = [
            KeyringPamStatus::default(),
            KeyringPamStatus {
                pam_module_installed: true,
                greetd_pam_present: true,
                greetd_auth_configured: false,
                greetd_session_configured: false,
                greeter_pam_isolated: false,
                passwd_pam_present: true,
                passwd_sync_configured: false,
            },
            KeyringPamStatus {
                pam_module_installed: true,
                greetd_pam_present: true,
                greetd_auth_configured: true,
                greetd_session_configured: true,
                greeter_pam_isolated: false,
                passwd_pam_present: true,
                passwd_sync_configured: true,
            },
            KeyringPamStatus {
                pam_module_installed: true,
                greetd_pam_present: true,
                greetd_auth_configured: true,
                greetd_session_configured: true,
                greeter_pam_isolated: true,
                passwd_pam_present: true,
                passwd_sync_configured: true,
            },
        ];

        for state in all_states {
            for pam in &pam_variants {
                let audit = KeyringAuditReport {
                    state,
                    daemon_installed: state != KeyringUnlockState::NotInstalled,
                    service_has_owner: matches!(
                        state,
                        KeyringUnlockState::LoginCollectionMissing
                            | KeyringUnlockState::Locked
                            | KeyringUnlockState::Unlocked
                    ),
                    login_collection_path: None,
                    login_keyring_file_exists: matches!(
                        state,
                        KeyringUnlockState::Locked | KeyringUnlockState::Unlocked
                    ),
                    pam: pam.clone(),
                };
                for loc in UiLocale::ALL {
                    let (desc, badge, ok) =
                        super::firewall_ports::format_keyring_security_summary(&audit, loc);
                    assert_eq!(
                        validate_single_language_copy(loc, &desc),
                        Ok(()),
                        "keyring desc violated {loc:?} copy purity: {desc:?}"
                    );
                    assert_eq!(
                        validate_single_language_copy(loc, badge),
                        Ok(()),
                        "keyring badge violated {loc:?} copy purity: {badge:?}"
                    );
                    let expect_ok = state == KeyringUnlockState::Unlocked
                        && !(pam.pam_module_installed
                            && pam.greetd_pam_present
                            && !pam.greetd_autounlock_ready());
                    assert_eq!(ok, expect_ok);
                }
            }
        }
    }
}
