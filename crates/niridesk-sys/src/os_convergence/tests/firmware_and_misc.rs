//! Unit tests for `os_convergence` covering users, biometrics and locale,
//! firmware & Thunderbolt/USB trust, CUPS IPP, OOBE eligibility, and rail layout edge cases.

use std::fs;

use super::super::*;
use super::TempDirGuard;

#[test]
fn users_wheel_guard_and_fprintd_pam() {
    // Synthetic local identity only. A host service account must never
    // count as a second administrator on a developer or CI machine.
    let users = niridesk_config::accounts::LocalAccounts::parse(
        "alice:x:1001:1001::/home/alice:/bin/sh\nservice:x:61200:1001::/var/lib/service:/bin/sh\n",
        "alice:x:1001:\nwheel:x:998:alice,service\n",
        "UID_MAX 65535\n",
        "/bin/sh\n",
        "passwd: files\ngroup: files\n",
    )
    .unwrap();
    assert_eq!(users.users().len(), 1);
    assert!(users.check("alice", "wheel", false).is_err());
    assert!(users.check("alice", "root", true).is_err());

    // Local rules start unknown. Old boolean snapshots never become
    // evidence of policy on the current host.
    let posture: FprintdPosture = serde_json::from_str(r#"{"lock_pam_enabled":true}"#).unwrap();
    assert_eq!(posture.lock, crate::system_ops::PamRuleState::Unknown);
}

#[test]
fn firmware_and_thunderbolt_usb_trust_redaction() {
    let td = TempDirGuard::new("trust");
    let tb = td.path().join("tb/0-1");
    fs::create_dir_all(&tb).unwrap();
    fs::write(tb.join("authorized"), "1\n").unwrap();
    fs::write(tb.join("device_name"), "CalDigit TS4\n").unwrap();
    fs::write(tb.join("vendor_name"), "CalDigit\n").unwrap();
    fs::write(tb.join("unique_id"), "a1b2c3d4-0000-1111-2222-deadbeefcafe\n").unwrap();

    let usb = td.path().join("usb/1-2");
    fs::create_dir_all(&usb).unwrap();
    fs::write(usb.join("idVendor"), "1050\n").unwrap();
    fs::write(usb.join("idProduct"), "0407\n").unwrap();
    fs::write(usb.join("product"), "YubiKey\n").unwrap();
    fs::write(usb.join("authorized"), "1\n").unwrap();

    let devs = scan_bus_trust_devices_in(&td.path().join("tb"), &td.path().join("usb"));
    assert_eq!(devs.len(), 2);
    assert_eq!((devs[0].bus.as_str(), devs[0].id_tag.as_str()), ("Thunderbolt", "…cafe"));
    assert_eq!(devs[1].id_tag, "1050:0407");
    assert_eq!(devs[1].authorized, Some(true));
    fs::remove_file(usb.join("authorized")).unwrap();
    let devices = scan_bus_trust_devices_in(&td.path().join("tb"), &td.path().join("usb"));
    assert_eq!(devices[1].authorized, None);
}

#[test]
fn cups_administration_never_accepts_a_job_or_arbitrary_endpoint() {
    // IPP roundtrips, malformed replies and missing sockets are exercised
    // at the private codec boundary in niridesk_config::cups::tests.
    use niridesk_config::cups::{Request, VERSION};
    for verb in ["pause", "resume", "default"] {
        let args = [VERSION.into(), verb.into(), "a".repeat(64)];
        assert_eq!(Request::parse(&args).unwrap().arguments(), args);
    }
    for verb in ["cancel", "print", "discover", "remove"] {
        assert!(Request::parse(&[VERSION.into(), verb.into(), "a".repeat(64)]).is_none());
    }
    for value in ["/run/untrusted.sock", "https://remote", "job-12", "../bad"] {
        assert!(Request::parse(&[VERSION.into(), "pause".into(), value.into()]).is_none());
    }
}

#[test]
fn oobe_all_markers_precedence_and_fail_closed_edge_cases() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    // Every single marker in EXISTING_USER_MARKERS must suppress OOBE when present as a regular file.
    for marker in EXISTING_USER_MARKERS {
        let td = TempDirGuard::new("oobe-marker");
        fs::write(td.path().join(marker), b"{}").unwrap();
        let elig = detect_oobe_eligibility_in(td.path(), false);
        assert_eq!(elig, OobeEligibility::ExistingConfiguredUser, "marker={marker}");
        assert!(!elig.should_auto_present());
    }

    // Symlink or directory named after a marker must NOT count as an existing configured user.
    let td_fake = TempDirGuard::new("oobe-fake-marker");
    let target = td_fake.path().join("real.json");
    fs::write(&target, b"{}").unwrap();
    symlink(&target, td_fake.path().join("appearance.json")).unwrap();
    fs::create_dir_all(td_fake.path().join("language.json")).unwrap();
    assert_eq!(detect_oobe_eligibility_in(td_fake.path(), false), OobeEligibility::FreshFirstRun);
    assert_eq!(load_oobe_state(td_fake.path()), None);
    assert_eq!(oobe_state_path(td_fake.path()), td_fake.path().join(OOBE_STATE_FILENAME));

    // Malformed, oversized (> 16 KiB), directory, and unset-flags oobe.json all fail closed to AlreadySkipped.
    for (tag, kind) in [("malformed", 0_u8), ("oversized", 1), ("dir", 2), ("neither", 3)] {
        let td = TempDirGuard::new(tag);
        let path = oobe_state_path(td.path());
        match kind {
            0 => fs::write(&path, b"{not json").unwrap(),
            1 => fs::write(&path, vec![b' '; 17 * 1024]).unwrap(),
            2 => fs::create_dir_all(&path).unwrap(),
            _ => fs::write(&path, br#"{"schema_version":1,"completed":false,"skipped":false,"updated_at_unix":0,"app_version":"0.2.0"}"#).unwrap(),
        }
        if kind != 3 {
            assert_eq!(load_oobe_state(td.path()), None, "case={tag}");
        } else {
            assert!(load_oobe_state(td.path()).is_some());
        }
        assert_eq!(detect_oobe_eligibility_in(td.path(), false), OobeEligibility::AlreadySkipped, "case={tag}");
    }

    // Precedence: skip_env > completed > skipped.
    let td_prec = TempDirGuard::new("oobe-prec");
    fs::set_permissions(td_prec.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let both = OobeState { schema_version: OOBE_SCHEMA_VERSION, completed: true, skipped: true, updated_at_unix: 1, app_version: "0.2.0".into() };
    save_oobe_state(td_prec.path(), &both).unwrap();
    assert_eq!(detect_oobe_eligibility_in(td_prec.path(), false), OobeEligibility::AlreadyCompleted);
    assert_eq!(detect_oobe_eligibility_in(td_prec.path(), true), OobeEligibility::SuppressedByEnv);
}

#[test]
fn rail_layout_slugs_validators_sanitization_and_probe_edge_cases() {
    use niridesk_ipc::UiLocale;
    use std::os::unix::fs::symlink;

    // 1. Slug aliases, roundtrips, and labels for RailClockFormat & RailControlSlot.
    for fmt in RailClockFormat::ALL {
        assert_eq!(RailClockFormat::from_slug(fmt.as_slug()), Some(fmt));
        assert!(!fmt.label(UiLocale::ZhCn).is_empty() && !fmt.label(UiLocale::EnUs).is_empty());
    }
    for (raw, want) in [
        (" 24H ", Some(RailClockFormat::Standard24)), ("standard-24", Some(RailClockFormat::Standard24)),
        ("12h", Some(RailClockFormat::Clock12h)), ("clock-12h", Some(RailClockFormat::Clock12h)),
        ("date", Some(RailClockFormat::Date24)), ("date-24", Some(RailClockFormat::Date24)),
        ("compact", Some(RailClockFormat::Compact24)), ("compact-24", Some(RailClockFormat::Compact24)),
        ("bogus", None),
    ] {
        assert_eq!(RailClockFormat::from_slug(raw), want, "clock slug {raw:?}");
    }
    for slot in RailControlSlot::CANONICAL {
        assert_eq!(RailControlSlot::from_slug(slot.as_slug()), Some(slot));
        assert!(!slot.label(UiLocale::ZhCn).is_empty() && !slot.label(UiLocale::EnUs).is_empty());
    }
    for (raw, want) in [
        ("volume", Some(RailControlSlot::Volume)), ("NETWORK", Some(RailControlSlot::Network)),
        ("bluetooth", Some(RailControlSlot::Bluetooth)), ("battery", Some(RailControlSlot::WirelessBattery)),
        ("wireless_battery", Some(RailControlSlot::WirelessBattery)), ("performance", Some(RailControlSlot::PerfMode)),
        ("perf_mode", Some(RailControlSlot::PerfMode)), ("notifications", Some(RailControlSlot::Notifications)),
        ("unknown", None),
    ] {
        assert_eq!(RailControlSlot::from_slug(raw), want, "slot slug {raw:?}");
    }

    // 2. Validator boundaries.
    let id_24 = "a".repeat(24);
    let id_25 = "a".repeat(25);
    assert!(is_valid_capsule_id("a") && is_valid_capsule_id("cap_1-z") && is_valid_capsule_id(&id_24));
    for bad in ["", "A", "a b", "a.b", "../x", id_25.as_str()] {
        assert!(!is_valid_capsule_id(bad), "expected invalid capsule id {bad:?}");
    }
    let unit_128 = "u".repeat(128);
    let unit_129 = "u".repeat(129);
    assert!(is_valid_systemd_unit("foo:bar_1-2.timer") && is_valid_systemd_unit(&unit_128));
    for bad in ["", "   ", "-bad", "a..b", "a/b", "bad unit", "a;id", unit_129.as_str()] {
        assert!(!is_valid_systemd_unit(bad), "expected invalid unit {bad:?}");
    }
    let zone_48 = "z".repeat(48);
    let zone_49 = "z".repeat(49);
    assert!(is_valid_thermal_zone_query("") && is_valid_thermal_zone_query("acpitz 0.1_x-y") && is_valid_thermal_zone_query(&zone_48));
    for bad in ["cpu;id", "cpu/0", "cpu\t0", "cpu\u{202E}", zone_49.as_str()] {
        assert!(!is_valid_thermal_zone_query(bad), "expected invalid zone {bad:?}");
    }

    // 3. Sanitization drops invalid/duplicate IDs and blank labels; clamps warn_c and max_chars; trims strings.
    let cleaned = RailLayoutConfig {
        capsules: vec![
            DeclarativeStatusCapsule { id: "bad id".into(), label: "OK".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 80 } },
            DeclarativeStatusCapsule { id: "empty_lbl".into(), label: "\u{202E}\t\n".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 80 } },
            DeclarativeStatusCapsule { id: " API ".into(), label: "ABCDEFGHIJ".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "cpu".into(), warn_c: 10 } },
            DeclarativeStatusCapsule { id: "api".into(), label: "DUP".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 81 } },
            DeclarativeStatusCapsule { id: "file1".into(), label: "F".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::FileText { path: "  /tmp/x  ".into(), max_chars: 0 } },
            DeclarativeStatusCapsule { id: "svc1".into(), label: "S".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SystemdUnit { unit: "  sshd.service  ".into(), user_bus: true } },
            DeclarativeStatusCapsule { id: "th_hi".into(), label: "T".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "z".repeat(60), warn_c: 200 } },
        ],
        ..RailLayoutConfig::default()
    }
    .sanitized();
    assert_eq!(cleaned.capsules.len(), 4);
    assert_eq!((cleaned.capsules[0].id.as_str(), cleaned.capsules[0].label.as_str()), ("api", "ABCDEFGH"));
    assert!(matches!(cleaned.capsules[0].probe, DeclarativeProbeKind::SysfsThermal { warn_c: 40, .. }));
    assert!(matches!(&cleaned.capsules[1].probe, DeclarativeProbeKind::FileText { path, max_chars: 1 } if path == "/tmp/x"));
    assert!(matches!(&cleaned.capsules[2].probe, DeclarativeProbeKind::SystemdUnit { unit, user_bus: true } if unit == "sshd.service"));
    assert!(matches!(&cleaned.capsules[3].probe, DeclarativeProbeKind::SysfsThermal { zone_name, warn_c: 120 } if zone_name.chars().count() == 48));

    // 4. load_from falls back to default on symlink or oversized (> 128 KiB) file.
    let td = TempDirGuard::new("rail-edge");
    let real_cfg = td.path().join("real.json");
    fs::write(&real_cfg, b"{}").unwrap();
    let sym_cfg = td.path().join("sym.json");
    symlink(&real_cfg, &sym_cfg).unwrap();
    assert_eq!(RailLayoutConfig::load_from(&sym_cfg), RailLayoutConfig::default());
    let big_cfg = td.path().join("big.json");
    fs::write(&big_cfg, vec![b' '; 130 * 1024]).unwrap();
    assert_eq!(RailLayoutConfig::load_from(&big_cfg), RailLayoutConfig::default());

    // 5. Evaluator edge cases: SystemdUnit skipped, thermal range/max/warn/non-thermal_zone, FileText empty/outside/bidi/max_chars.
    let svc_res = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "s".into(), label: "SVC".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SystemdUnit { unit: "pipewire.service".into(), user_bus: true } },
        td.path(), &[], false,
    );
    assert!(!svc_res.active && svc_res.text == "SVC ○" && matches!(svc_res.detail, RailProbeDetail::Service{user: true, state: RailUnitState::Skipped, ..}));
    let sys = td.path().join("sys");
    for (dir, ty, temp) in [("thermal_zone0", "x86_pkg", "60000"), ("thermal_zone1", "x86_pkg", "75000"), ("thermal_zone2", "x86_pkg", "141000"), ("thermal_zone3", "x86_pkg", "-21000"), ("ignore_dir", "x86_pkg", "99000")] {
        let p = sys.join(format!("class/thermal/{dir}"));
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("type"), format!("{ty}\n")).unwrap();
        fs::write(p.join("temp"), format!("{temp}\n")).unwrap();
    }
    let th_max = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "t1".into(), label: "CPU".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "x86_pkg".into(), warn_c: 75 } },
        &sys, &[], false,
    );
    assert!(th_max.active && th_max.warn && th_max.text == "CPU 75°");
    let th_bad = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "t2".into(), label: "CPU".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "cpu;evil".into(), warn_c: 75 } },
        &sys, &[], false,
    );
    assert!(!th_bad.active && th_bad.text == "CPU --");

    let safe = td.path().join("safe");
    let outside = td.path().join("outside");
    fs::create_dir_all(&safe).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let empty_f = safe.join("empty.txt");
    let long_f = safe.join("long.txt");
    let out_f = outside.join("secret.txt");
    fs::write(&empty_f, "   \n\t\n").unwrap();
    fs::write(&long_f, "0123456789ABCDEF\n").unwrap();
    fs::write(&out_f, "SECRET\n").unwrap();
    let eval_file = |p: String, max_chars: u8| evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "f".into(), label: "F".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::FileText { path: p, max_chars } },
        &sys, std::slice::from_ref(&safe), false,
    );
    assert!(!eval_file(empty_f.to_string_lossy().into_owned(), 6).active);
    assert_eq!(eval_file(long_f.to_string_lossy().into_owned(), 0).text, "F 0");
    assert_eq!(eval_file(long_f.to_string_lossy().into_owned(), 99).text, "F 0123456789AB");
    for bad in [
        "relative.txt".to_string(),
        out_f.to_string_lossy().into_owned(),
        format!("{}\u{202E}", long_f.display()),
        safe.to_string_lossy().into_owned(),
        format!("/{}", "a".repeat(260)),
    ] {
        let r = eval_file(bad.clone(), 6);
        assert!(!r.active && r.detail == RailProbeDetail::File(None), "bad path {bad:?}");
    }
    let port0 = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "p0".into(), label: "P".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 0 } },
        &sys, &[], false,
    );
    assert!(!port0.active && !port0.warn && port0.detail == RailProbeDetail::Port(0));
}
