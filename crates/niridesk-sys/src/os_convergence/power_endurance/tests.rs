//! Isolated sysfs, journal and policy simulations. Assert both the
//! reported values and the absence of any write to another endpoint.
//! No tests invoke the real reader, helper or manager.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use niridesk_config::{
    profile::{Key, Reading},
    proof::Operation,
};
use std::{cell::RefCell, fs, future::ready, os::unix::fs::symlink, path::Path};

fn attr(path: &Path, field: &str, data: &str) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join(field), format!("{data}\n")).unwrap();
}

fn sample(root: &Path) -> Diagnostics {
    telemetry::sample(&root.join("sys"), &root.join("proc"), &root.join("legacy"))
}

#[test]
fn energy_charge_and_peripherals_are_distinct_and_zero_is_not_missing() {
    let tree = create_unique_stage_dir("endurance-batteries").unwrap();
    let root = tree.0.join("sys/class/power_supply");
    let energy = root.join("CMB2");
    let charge = root.join("internal");
    for (name, kind, scope) in [
        ("CMB2", "Battery", "System"),
        ("internal", "Battery", "System"),
        ("BAT0", "Battery", "Device"),
        ("UPS", "UPS", "System"),
        ("BAT1", "Battery", "System"),
        ("AC", "Mains", "System"),
        ("empty", "Battery", "System"),
    ] {
        attr(&root.join(name), "type", kind);
        attr(&root.join(name), "scope", scope);
    }
    attr(&root.join("empty"), "present", "0");
    attr(&root.join("AC"), "online", "0");
    symlink("../../bus/usb", root.join("BAT1/subsystem")).unwrap();
    symlink(&charge, root.join("redundant")).unwrap();
    for (field, value) in [
        ("status", "Discharging"),
        ("capacity", "50"),
        ("energy_now", "25000000"),
        ("energy_full", "50000000"),
        ("energy_full_design", "62500000"),
        ("power_now", "10000000"),
        ("cycle_count", "120"),
    ] {
        attr(&energy, field, value);
    }
    for (field, value) in [
        ("status", "Charging"),
        ("voltage_now", "12000000"),
        ("charge_now", "2000000"),
        ("charge_full", "4000000"),
        ("current_now", "-2000000"),
        ("cycle_count", "0"),
    ] {
        attr(&charge, field, value);
    }
    let report = sample(&tree.0);
    assert_eq!(report.online, Some(false));
    assert!(!report.batteries_partial);
    assert_eq!(report.batteries.len(), 2);
    let a = &report.batteries[0];
    let b = &report.batteries[1];
    assert_eq!(
        (a.percent, a.cycles, a.minutes),
        (Some(50), Some(120), Some(150))
    );
    assert_eq!((a.watts, a.health_percent), (Some(10.0), Some(80.0)));
    assert_eq!((b.percent, b.cycles, b.minutes), (None, Some(0), Some(60)));
    assert_eq!(
        (b.energy_wh, b.full_wh, b.watts),
        (Some(24.0), Some(48.0), Some(24.0))
    );
    fs::remove_file(charge.join("voltage_now")).unwrap();
    attr(&charge, "capacity", "0");
    let report = sample(&tree.0);
    let b = &report.batteries[1];
    assert_eq!((b.percent, b.watts, b.minutes), (Some(0), None, Some(60)));
}

#[test]
fn absent_scopes_unknown_ups_malformed_and_inconsistent_readings_never_imply_a_charge() {
    let tree = create_unique_stage_dir("endurance-invalid").unwrap();
    let battery = tree.0.join("sys/class/power_supply/BAT0");
    assert!(sample(&tree.0).batteries.is_empty());
    attr(&battery, "type", "Battery");
    assert!(sample(&tree.0).batteries.is_empty());
    symlink("../../bus/acpi", battery.join("subsystem")).unwrap();
    for key in [
        "power_now",
        "voltage_now",
        "charge_now",
        "charge_full",
        "charge_full_design",
        "current_now",
    ] {
        attr(&battery, key, "1e305");
    }
    attr(&battery, "capacity", "175");
    attr(&battery, "energy_now", "-5000000");
    let snap = sample(&tree.0);
    let bat = &snap.batteries[0];
    assert!(bat.energy_wh.is_none() && bat.full_wh.is_none() && bat.design_wh.is_none());
    assert!(
        bat.percent.is_none()
            && bat.watts.is_none()
            && bat.health_percent.is_none()
            && bat.minutes.is_none()
    );
    attr(&battery, "energy_now", "100");
    attr(&battery, "energy_full", "90");
    attr(&battery, "status", "Discharging");
    attr(&battery, "power_now", "10");
    assert_eq!(sample(&tree.0).batteries[0].minutes, None);
    attr(&battery, "status", "Full");
    attr(&battery, "power_now", "0");
    assert_eq!(sample(&tree.0).batteries[0].watts, Some(0.0));
}

#[test]
fn mixed_hosts_and_cpus_unknown_switch_and_nonadditive_sensor_channels() {
    let tree = create_unique_stage_dir("endurance-sensors").unwrap();
    let sys = tree.0.join("sys");
    for (id, value) in [
        (9, "med_power_with_dipm"),
        (3, "min_power"),
        (1, "min_power"),
        (22, "bad\nraw"),
    ] {
        attr(
            &sys.join(format!("class/scsi_host/host{id}")),
            "link_power_management_policy",
            value,
        );
    }
    for (id, value) in [(4, "balance_power"), (7, "performance")] {
        attr(
            &sys.join(format!("devices/system/cpu/cpufreq/policy{id}")),
            "energy_performance_preference",
            value,
        );
    }
    attr(&tree.0.join("proc/sys/kernel"), "nmi_watchdog", "unknown");
    let policy = sys.join("module/pcie_aspm/parameters");
    attr(&policy, "policy", "default performance");
    let monitor = sys.join("class/hwmon/hwmon0");
    attr(&monitor, "name", "cpu\u{202e}pkg\t");
    attr(&monitor, "power1_average", "12000000");
    attr(&monitor, "power1_input", "35000000");
    attr(&monitor, "power6_input", "28000000");
    let idle = sys.join("class/hwmon/hwmon3");
    attr(&idle, "name", "amdgpu");
    attr(&idle, "power1_input", "91000000");
    attr(&idle.join("device/power"), "runtime_status", "suspended");
    let snap = sample(&tree.0);
    assert_eq!(snap.sata.counts.len(), 2);
    assert_eq!(snap.sata.counts["min_power"], 2);
    assert!(snap.sata.partial);
    assert_eq!(snap.epp.counts.len(), 2);
    assert_eq!((snap.aspm, snap.watchdog), (None, None));
    assert_eq!(snap.rails.len(), 2);
    assert_eq!(snap.rails[0].watts, 12.0);
    assert_eq!(snap.rails[1].watts, 28.0);
    assert!(snap.rails[0].label.contains("cpupkg"));
    attr(&policy, "policy", "[default] performance");
    attr(&tree.0.join("proc/sys/kernel"), "nmi_watchdog", "0");
    let snap = sample(&tree.0);
    assert_eq!(
        (snap.aspm.as_deref(), snap.watchdog),
        (Some("default"), Some(false))
    );
}

#[test]
fn historical_rule_is_only_detected_even_for_a_dangling_link() {
    let tree = create_unique_stage_dir("endurance-legacy").unwrap();
    let path = tree.0.join("legacy");
    assert_eq!(sample(&tree.0).legacy, Rule::Missing);
    fs::write(&path, "custom policy\n").unwrap();
    assert_eq!(sample(&tree.0).legacy, Rule::Present);
    assert_eq!(fs::read_to_string(&path).unwrap(), "custom policy\n");
    fs::remove_file(&path).unwrap();
    symlink("missing", &path).unwrap();
    assert_eq!(sample(&tree.0).legacy, Rule::Present);
    assert!(path.is_symlink());
}

fn old() -> Reading {
    Reading::from_identity(
        Key::new("platform-profile-8").unwrap(),
        "a".repeat(64),
        "quiet balanced turbo-v3",
        "balanced",
    )
    .unwrap()
}

#[tokio::test]
async fn runtime_receipts_bind_each_exact_revision_and_confirm_one_undo() {
    let root = create_unique_stage_dir("endurance-session").unwrap();
    let session = Session::at(root.0.clone(), Kind::Platform).unwrap();
    let cell = RefCell::new(old());
    let read = |_| ready(Ok(cell.borrow().clone()));
    let action = Action::load(old(), session.clone()).unwrap();
    for value in ["custom", "balanced", "performance", ""] {
        assert_eq!(action.proposed(&Selection::Preset(value.into())), None);
    }
    assert_eq!(action.proposed(&Selection::Undo), None);
    action
        .submit(
            Selection::Preset("turbo-v3".into()),
            read,
            |request, body, _| {
                assert_eq!(request.operation, Operation::Save);
                assert_eq!(body.as_deref(), Some("turbo-v3"));
                cell.replace(old().change("turbo-v3").unwrap());
                ready(Ok(request.desired))
            },
        )
        .await
        .unwrap();
    let next = cell.borrow().clone();
    let undo = Action::load(next.clone(), session.clone()).unwrap();
    assert_eq!(undo.proposed(&Selection::Undo).as_deref(), Some("balanced"));
    let newer = Reading::from_identity(
        next.key(),
        "b".repeat(64),
        "quiet balanced turbo-v3",
        "turbo-v3",
    )
    .unwrap();
    assert_eq!(
        Action::load(newer.clone(), session.clone())
            .unwrap()
            .proposed(&Selection::Undo),
        None
    );
    let result = undo
        .submit(
            Selection::Undo,
            |_| ready(Ok(newer.clone())),
            |_, _, _| ready(Err(Issue::Denied)),
        )
        .await;
    assert_eq!(result, Err(Issue::Changed));
    undo.submit(Selection::Undo, read, |request, body, _| {
        assert_eq!(request.operation, Operation::Undo);
        assert!(body.is_none());
        cell.replace(old());
        ready(Ok(request.desired))
    })
    .await
    .unwrap();
    assert_eq!(
        Action::load(old(), session)
            .unwrap()
            .proposed(&Selection::Undo),
        None
    );
}

#[tokio::test]
async fn missing_readback_dismissal_or_wrong_receipt_never_publishes_success() {
    let root = create_unique_stage_dir("endurance-readback").unwrap();
    let session = Session::at(root.0.clone(), Kind::Platform).unwrap();
    let action = Action::load(old(), session.clone()).unwrap();
    for (reply, issue) in [
        (Err(Issue::Denied), Issue::Denied),
        (Err(Issue::Cancelled), Issue::Cancelled),
        (Ok("b".repeat(64)), Issue::Unconfirmed),
        (
            Ok(old().change("quiet").unwrap().version()),
            Issue::Unconfirmed,
        ),
    ] {
        let result = action
            .submit(
                Selection::Preset("quiet".into()),
                |_| ready(Ok(old())),
                |_, _, _| ready(reply),
            )
            .await;
        assert_eq!(result, Err(issue));
        assert_eq!(
            Action::load(old().change("quiet").unwrap(), session.clone())
                .unwrap()
                .proposed(&Selection::Undo),
            None
        );
    }
}
