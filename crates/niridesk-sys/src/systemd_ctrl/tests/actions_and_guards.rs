//! Unit tests for systemd unit-name validation, critical-unit guards, invocation building,
//! Bidi sanitization and isolated systemd --root probes:
//!
//! - **What this file owns**: Security guardrails and invocation builders for `systemd_ctrl`.
//! - **Explicitly does NOT touch**: Never mutates system units or requires privileges.

use super::super::*;
use crate::{SystemOpsError, SystemdUnitAction};

#[test]
fn validates_unit_names_and_protects_critical_system_units() {
    assert!(is_valid_systemd_unit_name("pipewire.service"));
    assert!(is_valid_systemd_unit_name("user@1000.service"));
    assert!(is_valid_systemd_unit_name(
        "archlinux-keyring-wkd-sync.timer"
    ));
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
        assert!(
            build_systemd_control_invocation(critical, false, SystemdUnitAction::Stop).is_err()
        );
        assert!(
            build_systemd_control_invocation(critical, false, SystemdUnitAction::Disable).is_err()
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
        build_systemd_control_invocation("dbus-broker.service", false, SystemdUnitAction::Restart)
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
    assert!(!is_protected_critical_system_unit(
        "NetworkManager-wait-online.service"
    ));
    let (prog, args) =
        build_systemd_control_invocation("bluetooth.service", false, SystemdUnitAction::Enable)
            .unwrap();
    assert_eq!(prog, "pkexec");
    assert_eq!(
        args,
        vec![
            "systemctl",
            "--system",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "enable",
            "--",
            "bluetooth.service"
        ]
    );

    let (uprog, uargs) =
        build_systemd_control_invocation("pipewire.service", true, SystemdUnitAction::Restart)
            .unwrap();
    assert_eq!(uprog, "systemctl");
    assert_eq!(
        uargs,
        vec![
            "--user",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "--job-mode=fail",
            "restart",
            "--",
            "pipewire.service"
        ]
    );
}

#[tokio::test]
async fn queries_only_a_synthetic_systemd_root() {
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;
    use std::os::unix::fs::symlink;

    // Invalid names are rejected before command lookup, even on systems without systemd.
    assert!(matches!(
        inspect_systemd_unit_definition("../bad.service", false).await,
        Err(SystemOpsError::Validation(_))
    ));
    let Ok(mut cmd) = transport::command(false) else {
        return;
    };
    let ws = SocketWorkspace::new().unwrap();
    let root = ws.path();
    let vendor = root.join("usr/lib/systemd/system");
    let config = root.join("etc/systemd/system");
    let wants = config.join("multi-user.target.wants");
    fs::create_dir_all(&vendor).unwrap();
    fs::create_dir_all(&wants).unwrap();
    for unit in ["demo.service", "other.service", "worker@.service"] {
        fs::write(
            vendor.join(unit),
            "[Service]\nExecStart=/usr/bin/true\n[Install]\nWantedBy=multi-user.target\n",
        )
        .unwrap();
    }
    let dest = "/usr/lib/systemd/system/demo.service";
    symlink(dest, wants.join("demo.service")).unwrap();
    symlink(dest, config.join("custom.service")).unwrap();
    symlink(
        "/usr/lib/systemd/system/worker@.service",
        wants.join("worker@x.service"),
    )
    .unwrap();
    let query = |cmd: &mut tokio::process::Command| {
        cmd.arg("--root").arg(root).args(transport::flags(false));
    };
    query(&mut cmd);
    cmd.args(["list-unit-files", "--type=service,timer", "--output=json"]);
    let list = transport::bounded_read(cmd, 65536, false).await.unwrap();
    let states = parse_unit_files_json(&list);
    assert_eq!(states["demo.service"], "enabled");
    assert_eq!(states["other.service"], "disabled");
    for (unit, expected) in [
        ("demo.service", "enabled"),
        ("worker@x.service", "enabled"),
        ("worker@y.service", "disabled"),
    ] {
        let mut cmd = transport::command(false).unwrap();
        query(&mut cmd);
        cmd.args(["is-enabled", "--", unit]);
        let raw = transport::bounded_read(cmd, 65536, true).await.unwrap();
        assert_eq!(raw.lines().next(), Some(expected));
        if unit == "demo.service" {
            assert!(raw.lines().any(|line| line.ends_with("/custom.service")));
            assert!(
                raw.lines()
                    .any(|line| line.ends_with("/multi-user.target.wants/demo.service"))
            );
        }
    }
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
        assert!(
            !is_valid_systemd_unit_name(bad_unit),
            "must reject {bad_unit:?}"
        );
    }

    for sock in [
        "dbus.socket",
        "dbus-broker.socket",
        "systemd-journald.socket",
        "systemd-udevd-control.socket",
        "systemd-udevd-kernel.socket",
    ] {
        assert!(
            is_protected_critical_system_unit(sock),
            "must protect {sock}"
        );
        assert!(build_systemd_control_invocation(sock, false, SystemdUnitAction::Stop).is_err());
    }

    assert_eq!(parse_systemd_duration_ms("999999999999999999999w"), None);
    assert_eq!(parse_systemd_duration_ms("2.5s"), Some(2_500));

    let time_bidi = parse_systemd_analyze_time("Startup finished in 1s (kernel) = 1s\u{202E}\x07");
    assert_eq!(
        time_bidi.summary_line,
        "Startup finished in 1s (kernel) = 1s"
    );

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
    assert!(
        units.is_empty(),
        "never normalize a forged state into an actionable one"
    );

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

    // Critical service stop/disable/restart is blocked even before canonicalization.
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
        assert!(
            is_restart_fatal_system_unit(fatal),
            "expected {fatal:?} restart-fatal"
        );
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
        // Explicit, non-template names are required for every operation.
        let concrete = fatal.ends_with(".service") && !fatal.contains("@.");
        assert_eq!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Start).is_ok(),
            concrete
        );
        assert_eq!(
            build_systemd_control_invocation(fatal, false, SystemdUnitAction::Enable).is_ok(),
            concrete
        );
    }

    // Non-fatal critical services allow Restart.
    for restart_ok in [
        "systemd-journald.service",
        "systemd-udevd.service",
        "polkit.service",
        "NetworkManager.service",
        "networkmanager.service",
        "systemd-udevd-control.socket",
    ] {
        assert!(!is_restart_fatal_system_unit(restart_ok));
        assert!(
            build_systemd_control_invocation(restart_ok, false, SystemdUnitAction::Restart).is_ok(),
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

    // A user session still depends on its own message bus and compositor.
    for action in [
        SystemdUnitAction::Stop,
        SystemdUnitAction::Disable,
        SystemdUnitAction::Restart,
    ] {
        for protected in ["dbus-broker.service", "niri.service", "dbus.socket"] {
            assert!(build_systemd_control_invocation(protected, true, action).is_err());
        }
    }
    assert!(
        build_systemd_control_invocation(
            "niridesk-shell.service",
            true,
            SystemdUnitAction::Restart
        )
        .is_ok()
    );
    for fatal in [
        "display-manager.service",
        "greetd.service",
        "user-runtime-dir@1000.service",
        "dbus.socket",
    ] {
        assert!(check_service_action(fatal, false, SystemdUnitAction::Restart).is_err());
    }
    for unsafe_start in [
        "shutdown.target",
        "systemd-poweroff.service",
        "foo@.service",
        "plain",
    ] {
        assert!(check_service_action(unsafe_start, false, SystemdUnitAction::Start).is_err());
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
        assert!(
            is_valid_systemd_unit_name(valid),
            "expected valid: {valid:?}"
        );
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
