//! Domain 8 tests covering firewall port validation, Flatpak sandbox permissions,
//! live containers/Waydroid helpers, non-hybrid CPU presets, and keyring 6-state copy.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ContainerRuntime, ContainerState, CpuTopologyInfo, FirewallBackendKind, FlatpakAppInfo,
    FlatpakAppsReport, FlatpakPermission, FlatpakScope, ListeningPortInfo, LiveContainerInfo,
    WaydroidAppInfo,
};

use super::super::containers::{
    filter_waydroid_apps, format_container_state_label, format_live_containers_badge,
    format_waydroid_count_badge, short_container_id,
};
use super::super::firewall_ports::{
    self, FirewallPortInputError, FirewallRuleDeleteKind, classify_firewall_rule_delete,
    firewall_backend_badge_text, format_listening_endpoint, format_ports_exposure_badges,
    format_process_owner, parse_firewall_port_input, sort_listening_ports,
};
use super::super::flatpak_sandbox::{
    filter_flatpak_apps, flatpak_permission_meta, format_flatpak_count_badge,
    format_flatpak_scope_label,
};
use super::super::installed_autostart::{
    CpuPresetKind, build_cpu_presets_for_topology, format_compact_cpu_pin_badge,
    matching_cpu_preset,
};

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
                arch: "x86_64".into(),
                active: "abcdef012345".into(),
            },
            FlatpakAppInfo {
                app_id: "com.obsproject.Studio".into(),
                name: "OBS Studio".into(),
                version: "31.0".into(),
                branch: "stable".into(),
                origin: "flathub".into(),
                scope: FlatpakScope::User,
                size: "410 MB".into(),
                arch: "x86_64".into(),
                active: "abc123456789".into(),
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
                        firewall_ports::format_keyring_security_summary(&audit, loc);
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
