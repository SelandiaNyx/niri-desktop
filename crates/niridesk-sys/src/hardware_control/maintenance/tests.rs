//! Synthetic list and property replies only. No service access, clock,
//! account data, package-manager or privilege prompts are necessary.

use super::{
    MaintenanceField as F, MaintenanceIssue as E, MaintenanceKind as K,
    MaintenanceStatus as Status, inventory::parse, transaction::reversible, verify::relation,
};
use crate::systemd_ctrl::ServiceRelations;
use niridesk_config::services::{Target, parse_show};
use serde_json::json;

fn files(kind: K, on: bool) -> String {
    json!([
        {"unit_file":kind.unit(),"state":if on {"enabled"}else{"disabled"}},
        {"unit_file":kind.companion(),"state":if kind==K::Trim {"static"}else{"disabled"}}
    ])
    .to_string()
}

pub(super) fn status(kind: K, running: bool, on: bool, paired: bool) -> Status {
    let mut records = vec![];
    if running {
        records.push(json!({"unit":kind.unit(),"load":"loaded","active":"active","sub":if kind==K::Memory {"running"}else{"waiting"}}));
    }
    if paired {
        records.push(json!({"unit":kind.companion(),"load":"loaded","active":"active","sub":if kind==K::Memory {"listening"}else{"running"}}));
    }
    let loaded = serde_json::to_string(&records).unwrap();
    Status {
        kind,
        state: parse(kind, &files(kind, on), &loaded),
    }
}

#[test]
fn runtime_and_startup_are_independent_and_memory_never_changes_install_links() {
    for active in [true, false] {
        for enabled in [true, false] {
            let timer = status(K::Trim, active, enabled, false);
            assert_eq!(timer.value(F::Startup), Some(enabled));
            assert_eq!(timer.value(F::Running), Some(active));
            let changed = timer
                .state
                .as_ref()
                .unwrap()
                .changed(K::Trim, F::Startup, !enabled)
                .unwrap();
            assert_eq!(changed.primary.value(F::Running), Some(active));
            assert_eq!(changed.primary.value(F::Startup), Some(!enabled));
            let memory = status(K::Memory, active, enabled, active);
            assert_eq!(memory.value(F::Startup), Some(enabled));
            assert_eq!(memory.issue(F::Startup), Some(E::PairedStartup));
            assert_eq!(
                memory
                    .state
                    .as_ref()
                    .unwrap()
                    .changed(K::Memory, F::Startup, !enabled),
                Err(E::PairedStartup)
            );
        }
    }
}

#[test]
fn an_inactive_socket_started_as_a_dependency_has_no_exact_service_inverse() {
    let old = status(K::Memory, false, false, false);
    let active = status(K::Memory, true, false, true);
    let stopped = status(K::Memory, false, false, true);
    assert_eq!(
        old.state
            .as_ref()
            .unwrap()
            .changed(K::Memory, F::Running, true),
        active.state
    );
    assert!(!reversible(&old, &active, F::Running, true));
    assert!(reversible(&stopped, &active, F::Running, true));
    assert!(reversible(&active, &stopped, F::Running, false));
    assert_eq!(
        status(K::Trim, true, false, true).issue(F::Running),
        Some(E::Busy)
    );
}

#[test]
fn active_or_enabled_competitor_blocks_start_but_permits_a_safe_stop() {
    for (enabled, running) in [(true, false), (false, true), (false, false)] {
        let f = format!(
            r#"{},{{"unit_file":"earlyoom.service","state":"{}"}}]"#,
            files(K::Memory, false).trim_end_matches(']'),
            if enabled { "enabled" } else { "disabled" }
        );
        let mut items = vec![];
        if running {
            items.push(json!({"unit":"earlyoom.service","active":"active","sub":"running","load":"loaded"}))
        }
        let data = parse(K::Memory, &f, &serde_json::to_string(&items).unwrap()).unwrap();
        assert_eq!(
            data.issue(K::Memory, F::Running),
            (running || enabled).then_some(E::Competing)
        );
        items.push(
            json!({"unit":K::Memory.unit(),"active":"active","sub":"running","load":"loaded"}),
        );
        let active = parse(K::Memory, &f, &serde_json::to_string(&items).unwrap()).unwrap();
        assert_eq!(active.issue(K::Memory, F::Running), None);
    }
}

#[test]
fn missing_masked_or_unknown_information_never_implies_a_writable_switch() {
    let missing = Status {
        kind: K::Trim,
        state: parse(K::Trim, "[]", "[]"),
    };
    assert_eq!(missing.value(F::Running), None);
    assert_eq!(missing.issue(F::Running), Some(E::Missing));
    let file = files(K::Trim, false);
    for key in [
        "masked",
        "masked-runtime",
        "linked",
        "enabled-runtime",
        "alias",
        "custom",
    ] {
        let status = Status {
            kind: K::Trim,
            state: parse(K::Trim, &file.replace("disabled", key), "[]"),
        };
        assert_eq!(status.issue(F::Startup), Some(E::Custom));
        assert_eq!(status.issue(F::Running), Some(E::Custom));
    }
    for item in [
        "",
        r#"[{"unit":"fstrim.timer"}]"#,
        r#"[{"unit":"other.service","state":"disabled"}]"#,
    ] {
        assert!(parse(K::Trim, item, "[]").is_err());
    }
    let fixture = json!({"unit":K::Trim.unit(),"active":"failed","sub":"failed","load":"loaded"});
    let bad = Status {
        kind: K::Trim,
        state: parse(K::Trim, &file, &json!([fixture]).to_string()),
    };
    assert_eq!(bad.issue(F::Running), Some(E::Failed));
    assert_eq!(bad.value(F::Running), None);
    assert_eq!(bad.value(F::Startup), Some(false));
    assert_eq!(
        parse(K::Trim, &file, &json!([fixture, fixture]).to_string()),
        Err(E::Custom)
    );
    for unit in [
        "../fstrim.timer",
        "fstrim.timer\n",
        "fstrim.timer\u{202e}",
        "dbus.service",
    ] {
        let ids = json!([{"unit_file":unit,"state":"disabled"}]);
        assert_eq!(parse(K::Trim, &ids.to_string(), "[]"), Err(E::Custom));
    }
}

fn record(unit: &str) -> ServiceRelations {
    let target = Target {
        unit: unit.into(),
        user: false,
        package: None,
    };
    let view=parse_show(&target,&format!(
        "Id={unit}\nNames={unit}\nLoadState=loaded\nActiveState=inactive\nSubState=dead\n\
        UnitFileState=disabled\nFragmentPath=/usr/lib/systemd/system/{unit}\nDropInPaths=\nTransient=no\n\
        NeedDaemonReload=no\nJob=\nCanStart=yes\nCanStop=yes\nRefuseManualStart=no\nRefuseManualStop=no\n\
        StateChangeTimestampMonotonic=4123\nInvocationID=\nType=simple\nRemainAfterExit=no\nResult=success\n\
        ConditionResult=yes\nTriggeredBy=\nConflicts=shutdown.target\nRequires=basic.target\n"
    )).unwrap();
    ServiceRelations {
        snapshot: view,
        triggers: vec![],
        triggered_by: vec![],
        requires: vec![],
    }
}

#[test]
fn a_timer_and_its_activation_service_have_to_agree_and_use_known_definitions() {
    let timer = K::Trim;
    let mut main = record(timer.unit());
    let mut partner = record(timer.companion());
    main.snapshot.trigger_service = Some(timer.companion().into());
    main.triggers.push(timer.companion().into());
    // A second systemctl process may observe a newly loaded, idle
    // service whose inactive timer was already garbage-collected.
    assert_eq!(relation(timer, &main, &partner), Ok(()));
    for bad_main in [true, false] {
        let (mut source, mut dest) = (main.clone(), partner.clone());
        let changed = if bad_main { &mut source } else { &mut dest };
        changed.snapshot.status.active = "active".into();
        assert_eq!(relation(timer, &source, &dest), Err(E::Custom));
    }
    let mut renamed = main.clone();
    renamed.triggers.clear();
    assert_eq!(relation(timer, &renamed, &partner), Err(E::Custom));
    partner.triggered_by.push(timer.unit().into());
    assert_eq!(relation(timer, &main, &partner), Ok(()));
    let first = partner.clone();
    partner.triggered_by.push("unexpected.timer".into());
    assert_eq!(relation(timer, &main, &partner), Err(E::Custom));
    let mut other = first.clone();
    other.snapshot.additions.push("custom.conf".into());
    assert_eq!(relation(timer, &main, &other), Err(E::Custom));
    main.snapshot.trigger_service = Some("manual.service".into());
    assert_eq!(relation(timer, &main, &first), Err(E::Custom));
}

#[test]
fn known_oom_alias_does_not_allow_foreign_or_unrequired_sockets() {
    let memory = K::Memory;
    let mut main = record(memory.unit());
    let mut partner = record(memory.companion());
    main.snapshot
        .names
        .insert("dbus-org.freedesktop.oom1.service".into());
    main.triggered_by.push(memory.companion().into());
    partner.triggers.push(memory.unit().into());
    assert_eq!(relation(memory, &main, &partner), Err(E::Custom));
    main.requires.push(memory.companion().into());
    assert_eq!(relation(memory, &main, &partner), Ok(()));
    main.snapshot.names.insert("foreign.service".into());
    assert_eq!(relation(memory, &main, &partner), Err(E::Custom));
}
