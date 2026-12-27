//! Unit tests for systemd unit-name validation, critical-unit guards, invocation building,
//! Bidi sanitization, and read-only live host probes:
//!
//! - **What this file owns**: Security guardrails and invocation builders for `systemd_ctrl`.
//! - **Explicitly does NOT touch**: Never mutates system units or requires privileges.

use super::super::units::command_in_path;
use super::super::*;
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

    let tiny = super::super::units::truncate_utf8_with_notice("hello world", 5);
    assert!(tiny.len() <= 5);
    assert_eq!(tiny, "hello");
}

#[test]
fn critical_unit_protection_covers_bare_names_case_user_scope_and_actions() {
    // Bare service stems, whitespace, mixed case for NetworkManager, and root/template user managers.
    for critical in [
        "dbus",
        "dbus-broker",
        "systemd-journald",
        "systemd-logind",
        "systemd-udevd",
        "polkit",
        "NetworkManager",
        "networkmanager",
        "networkmanager.service",
        "NETWORKMANAGER.service",
        "user@.service",
        "user@0.service",
        "user@1000.service",
        " dbus.service ",
        "systemd-journald-dev-log.socket",
        "systemd-journald-audit.socket",
    ] {
        assert!(
            is_protected_critical_system_unit(critical),
            "expected {critical:?} to be protected"
        );
    }

    // Empty/whitespace and unrelated unit types (.timer/.target/.path) are not treated as protected.
    for non_critical in [
        "",
        "   ",
        "dbus.timer",
        "dbus.target",
        "polkit.path",
        "systemd-logind.socket",
        "polkit.socket",
        "NetworkManager.socket",
    ] {
        assert!(
            !is_protected_critical_system_unit(non_critical),
            "did not expect {non_critical:?} to be protected"
        );
        assert!(
            !is_restart_fatal_system_unit(non_critical),
            "did not expect {non_critical:?} to be restart-fatal"
        );
    }

    // Restart-fatal system units block Restart on system scope only (not Start/Enable).
    for fatal in [
        "dbus",
        "dbus.service",
        "dbus-broker",
        "dbus-broker.service",
        "systemd-logind",
        "systemd-logind.service",
        "user@.service",
        "user@0.service",
        "user@1000.service",
    ] {
        assert!(is_restart_fatal_system_unit(fatal), "expected {fatal:?} restart-fatal");
        assert!(matches!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Restart),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Stop),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Disable),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Start).is_ok()
        );
        assert!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Enable).is_ok()
        );
    }

    // Non-fatal critical services allow Restart, and core sockets still allow Start/Enable/Restart.
    for restart_ok in [
        "systemd-journald.service",
        "systemd-udevd.service",
        "polkit.service",
        "NetworkManager.service",
        "networkmanager.service",
        "dbus.socket",
        "dbus-broker.socket",
        "systemd-udevd-control.socket",
    ] {
        assert!(!is_restart_fatal_system_unit(restart_ok));
        assert!(
            build_systemd_control_invocation(restart_ok, false, SystemdUnitAction::Restart)
                .is_ok(),
            "expected restart allowed for {restart_ok}"
        );
    }

    // Protected socket units block Stop and Disable on system scope.
    for sock in [
        "dbus.socket",
        "dbus-broker.socket",
        "systemd-journald.socket",
        "systemd-journald-dev-log.socket",
        "systemd-journald-audit.socket",
        "systemd-udevd-control.socket",
        "systemd-udevd-kernel.socket",
    ] {
        assert!(matches!(
            build_systemd_control_invocation(sock, false, SystemdUnitAction::Stop),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            build_systemd_control_invocation(sock, false, SystemdUnitAction::Disable),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }

    // User-scope invocations bypass system critical guards and use `systemctl --user`.
    for action in [
        SystemdUnitAction::Stop,
        SystemdUnitAction::Disable,
        SystemdUnitAction::Restart,
    ] {
        let (prog, args) =
            build_systemd_control_invocation("dbus-broker.service", true, action).unwrap();
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            vec!["--user", action.as_cli_verb(), "dbus-broker.service"]
        );
    }
}

#[test]
fn validates_unit_names_against_length_bounds_metachars_and_all_bidi_chars() {
    let max_valid = "a".repeat(128);
    assert!(is_valid_systemd_unit_name(&max_valid));
    assert!(!is_valid_systemd_unit_name(&"a".repeat(129)));

    for valid in [
        "a",
        "foo_bar-1@baz.timer",
        "dev-sda1.device",
        "user@0.service",
        "cups.socket",
    ] {
        assert!(is_valid_systemd_unit_name(valid), "expected valid: {valid:?}");
    }

    // All 17 canonical Unicode Bidi/invisible format characters must be rejected.
    for ch in [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ] {
        let candidate = format!("svc{ch}.service");
        assert!(
            !is_valid_systemd_unit_name(&candidate),
            "must reject bidi char U+{:04X}",
            ch as u32
        );
        assert!(matches!(
            build_systemd_control_invocation(&candidate, false, SystemdUnitAction::Start),
            Err(SystemOpsError::Validation(_))
        ));
        assert!(matches!(
            build_systemd_control_invocation(&candidate, true, SystemdUnitAction::Start),
            Err(SystemOpsError::Validation(_))
        ));
    }

    for bad in [
        "-start.service",
        ".hidden",
        "@instance.service",
        "end.",
        "a..b.service",
        "foo;rm.service",
        "foo&bar.service",
        "foo|bar.service",
        "foo$(id).service",
        "foo`id`.service",
        "foo\nbar.service",
        "foo\rbar.service",
        "foo\0bar.service",
        "foo\\bar.service",
        "foo'bar.service",
        "foo\"bar.service",
        "foo*.service",
        "foo?.service",
    ] {
        assert!(!is_valid_systemd_unit_name(bad), "must reject {bad:?}");
    }
}
