//! Unit tests for systemd unit validation, enablement parsing, boot profiler, and Snapper JSON.

use super::units::{command_in_path, truncate_utf8_with_notice};
use super::*;
use crate::{SystemOpsError, SystemdUnitAction};

    #[test]
    fn validates_unit_names_and_protects_critical_system_units() {
        assert!(is_valid_systemd_unit_name("pipewire.service"));
        assert!(is_valid_systemd_unit_name("user@1000.service"));
        assert!(is_valid_systemd_unit_name("archlinux-keyring-wkd-sync.timer"));
        assert!(!is_valid_systemd_unit_name(""));
        assert!(!is_valid_systemd_unit_name("-bad.service"));
        assert!(!is_valid_systemd_unit_name("foo/bar.service"));
        assert!(!is_valid_systemd_unit_name("foo bar.service"));
        assert!(!is_valid_systemd_unit_name(&"a".repeat(129)));

        for critical in [
            "dbus.service",
            "dbus-broker.service",
            "systemd-journald.service",
            "systemd-logind.service",
            "systemd-udevd.service",
            "polkit.service",
            "NetworkManager.service",
            "user@1000.service",
        ] {
            assert!(
                is_protected_critical_system_unit(critical),
                "expected {critical} to be protected"
            );
            assert!(build_systemd_control_invocation(critical, false, SystemdUnitAction::Stop).is_err());
            assert!(
                build_systemd_control_invocation(critical, false, SystemdUnitAction::Disable)
                    .is_err()
            );
        }

        // Restart is allowed on non-session-fatal critical services like NetworkManager & polkit,
        // while blocked on core D-Bus / logind session managers.
        assert!(
            build_systemd_control_invocation(
                "NetworkManager.service",
                false,
                SystemdUnitAction::Restart
            )
            .is_ok()
        );
        assert!(
            build_systemd_control_invocation("polkit.service", false, SystemdUnitAction::Restart)
                .is_ok()
        );
        assert!(
            build_systemd_control_invocation(
                "dbus-broker.service",
                false,
                SystemdUnitAction::Restart
            )
            .is_err()
        );
        assert!(
            build_systemd_control_invocation(
                "systemd-logind.service",
                false,
                SystemdUnitAction::Restart
            )
            .is_err()
        );

        // Non-critical units allow full Polkit actions
        assert!(!is_protected_critical_system_unit("bluetooth.service"));
        assert!(!is_protected_critical_system_unit("NetworkManager-wait-online.service"));
        let (prog, args) =
            build_systemd_control_invocation("bluetooth.service", false, SystemdUnitAction::Enable)
                .unwrap();
        assert_eq!(prog, "pkexec");
        assert_eq!(args, vec!["systemctl", "enable", "bluetooth.service"]);

        let (uprog, uargs) =
            build_systemd_control_invocation("pipewire.service", true, SystemdUnitAction::Restart)
                .unwrap();
        assert_eq!(uprog, "systemctl");
        assert_eq!(uargs, vec!["--user", "restart", "pipewire.service"]);
    }

    #[test]
    fn parses_unit_files_json_with_template_fallback() {
        let raw = r#"[
            {"unit_file":"bluetooth.service","state":"enabled","preset":"disabled"},
            {"unit_file":"arch-audit.service","state":"disabled","preset":"disabled"},
            {"unit_file":"dconf.service","state":"static","preset":null},
            {"unit_file":"cups.service","state":"masked","preset":"disabled"},
            {"unit_file":"user@.service","state":"static","preset":null}
        ]"#;
        let map = parse_unit_files_json(raw);
        assert_eq!(lookup_unit_enablement(&map, "bluetooth.service"), Some("enabled"));
        assert_eq!(lookup_unit_enablement(&map, "arch-audit.service"), Some("disabled"));
        assert_eq!(lookup_unit_enablement(&map, "dconf.service"), Some("static"));
        assert_eq!(lookup_unit_enablement(&map, "cups.service"), Some("masked"));
        assert_eq!(lookup_unit_enablement(&map, "user@1000.service"), Some("static"));
        assert_eq!(lookup_unit_enablement(&map, "nonexistent.service"), None);

        assert!(parse_unit_files_json("not valid json").is_empty());
    }

    #[test]
    fn parses_systemd_analyze_time_and_blame_accurately() {
        let time_raw = "\
Startup finished in 15.925s (firmware) + 3.545s (loader) + 1.663s (kernel) + 1.598s (initrd) + 2.733s (userspace) = 25.464s
graphical.target reached after 2.481s in userspace.";
        let parsed = parse_systemd_analyze_time(time_raw);
        assert!(parsed.available);
        assert_eq!(parsed.total_ms, Some(25_464));
        assert_eq!(parsed.firmware_ms, Some(15_925));
        assert_eq!(parsed.loader_ms, Some(3_545));
        assert_eq!(parsed.kernel_ms, Some(1_663));
        assert_eq!(parsed.initrd_ms, Some(1_598));
        assert_eq!(parsed.userspace_ms, Some(2_733));

        let vm_time = "Startup finished in 890ms (kernel) + 1min 2.110s (userspace) = 1min 3.000s";
        let vm = parse_systemd_analyze_time(vm_time);
        assert!(vm.available);
        assert_eq!(vm.firmware_ms, None);
        assert_eq!(vm.kernel_ms, Some(890));
        assert_eq!(vm.userspace_ms, Some(62_110));
        assert_eq!(vm.total_ms, Some(63_000));

        let container_err = "Bootup is not yet finished.\nPlease try again later.";
        let unavail = parse_systemd_analyze_time(container_err);
        assert!(!unavail.available);
        assert_eq!(unavail.total_ms, None);

        let blame_raw = "\
10min 43.108s archlinux-keyring-wkd-sync.service
      11.401s niridesk-restic-backup.service
       518ms docker.service
       820us systemd-random-seed.service
       120ms man-db.timer
";
        let blame = parse_systemd_analyze_blame(blame_raw, 4);
        assert_eq!(blame.len(), 4);
        assert_eq!(blame[0].unit, "archlinux-keyring-wkd-sync.service");
        assert_eq!(blame[0].duration_ms, 643_108);
        assert_eq!(blame[0].duration_label, "10min 43.108s");
        assert_eq!(blame[1].duration_ms, 11_401);
        assert_eq!(blame[2].duration_ms, 518);
        assert_eq!(blame[3].duration_ms, 1);
    }

    #[test]
    fn parses_snapper_json_and_truncates_utf8_cleanly() {
        let configs_raw = r#"{"configs":[{"config":"home","subvolume":"/home"},{"config":"root","subvolume":"/"}]}"#;
        assert_eq!(
            parse_snapper_configs_json(configs_raw),
            vec!["home".to_string(), "root".to_string()]
        );

        let snaps_raw = r#"{
          "root": [
            {"number": 0, "type": "single", "date": "", "description": "current"},
            {"number": 100, "type": "single", "date": "2026-11-28 06:14:50", "description": "Baseline"},
            {"number": 610, "type": "pre", "date": "2026-12-14 09:18:48", "description": "pacman upgrade"},
            {"number": 611, "type": "post", "date": "2026-12-14 09:18:49", "description": "antigravity-cli"}
          ]
        }"#;
        let parsed = parse_snapper_json(snaps_raw, 2);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, 611);
        assert_eq!(parsed[0].snap_type, "post");
        assert_eq!(parsed[0].config, "root");
        assert_eq!(parsed[1].id, 610);

        assert!(parse_snapper_json("invalid", 5).is_empty());

        let long = "中".repeat(15_000);
        let truncated = truncate_utf8_with_notice(&long, MAX_UNIT_DEFINITION_BYTES);
        assert!(truncated.len() <= MAX_UNIT_DEFINITION_BYTES);
        assert!(truncated.contains("[truncated at 32 KiB]"));
    }

    #[tokio::test]
    async fn probes_live_host_systemd_enablement_boot_and_snapper_readonly() {
        let sys_enable = list_systemd_unit_enablement(false).await;
        if command_in_path("systemctl") {
            assert!(
                !sys_enable.is_empty(),
                "expected system systemd unit-files map on Arch host"
            );
            // Read-only definition lookup on a real existing unit
            if let Some(unit) = sys_enable
                .keys()
                .find(|k| is_valid_systemd_unit_name(k) && k.ends_with(".service"))
            {
                let def = inspect_systemd_unit_definition(unit, false)
                    .await
                    .expect("systemctl cat should read system unit without privilege");
                assert!(!def.is_empty());
                assert!(def.len() <= MAX_UNIT_DEFINITION_BYTES);
            }
        }

        // Validation error must reject invalid unit name before touching systemctl
        assert!(matches!(
            inspect_systemd_unit_definition("../bad.service", false).await,
            Err(SystemOpsError::Validation(_))
        ));

        let boot = probe_boot_performance(12).await;
        if boot.available {
            assert!(boot.total_ms.is_some() || !boot.blame_entries.is_empty());
            assert!(boot.blame_entries.len() <= 12);
        }

        // Read-only snapper probe never errors even if unprivileged or absent
        let snaps = probe_snapper_snapshots(6).await;
        assert!(snaps.len() <= 6);
        assert!(snaps.iter().all(|s| s.id > 0));
    }

    #[test]
    fn hardens_unit_validation_socket_guards_duration_overflow_and_bidi_sanitization() {
        for bad_unit in [
            ".",
            "..",
            "foo..bar.service",
            ".hidden.service",
            "@.service",
            "trailing.",
            "bidi\u{202E}.service",
            "ctrl\x07.service",
        ] {
            assert!(!is_valid_systemd_unit_name(bad_unit), "must reject {bad_unit:?}");
        }

        for sock in [
            "dbus.socket",
            "dbus-broker.socket",
            "systemd-journald.socket",
            "systemd-udevd-control.socket",
            "systemd-udevd-kernel.socket",
        ] {
            assert!(is_protected_critical_system_unit(sock), "must protect {sock}");
            assert!(build_systemd_control_invocation(sock, false, SystemdUnitAction::Stop).is_err());
        }

        assert_eq!(parse_systemd_duration_ms("999999999999999999999w"), None);
        assert_eq!(parse_systemd_duration_ms("2.5s"), Some(2_500));

        let time_bidi = parse_systemd_analyze_time("Startup finished in 1s (kernel) = 1s\u{202E}\x07");
        assert_eq!(time_bidi.summary_line, "Startup finished in 1s (kernel) = 1s");

        let blame = parse_systemd_analyze_blame(
            "1.2s dev-disk-by\\x2duuid-abc.device\n0.5s evil\u{202E}\x07.service\n",
            8,
        );
        assert_eq!(blame.len(), 2);
        assert_eq!(blame[0].unit, "dev-disk-by\\x2duuid-abc.device");
        assert_eq!(blame[1].unit, "evil.service");

        let units_json = r#"[
            {"unit_file":"good.service","state":"en\u202Eabled\u0007"},
            {"unit_file":"bad\u202E.service","state":"enabled"}
        ]"#;
        let units = parse_unit_files_json(units_json);
        assert_eq!(units.len(), 1);
        assert_eq!(units.get("good.service").map(String::as_str), Some("enabled"));

        let cfgs = parse_snapper_configs_json(
            r#"{"configs":[{"config":"../root"},{"config":"foo..bar"},{"config":"root"}]}"#,
        );
        assert_eq!(cfgs, vec!["root".to_string()]);

        let snaps = parse_snapper_json(
            r#"{
              "../evil":[{"number":1,"type":"pre","date":"2026-01-01","description":"bad"}],
              "root":[{"number":5,"type":"po\u202Est","date":"2026-01-02\u0007","description":"up\u2066date\n\u001b[31m"}]
            }"#,
            10,
        );
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].config, "root");
        assert_eq!(snaps[0].snap_type, "post");
        assert_eq!(snaps[0].date, "2026-01-02");
        assert_eq!(snaps[0].description, "update [31m");

        let tiny = truncate_utf8_with_notice("hello world", 5);
        assert!(tiny.len() <= 5);
        assert_eq!(tiny, "hello");
    }
