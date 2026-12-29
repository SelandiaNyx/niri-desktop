//! Synthetic systemctl tables and preference files. No host directory,
//! daemon, bus, package metadata or time service is queried in this suite.
use super::*;

const FILES: &str = r#"[{"unit_file":"systemd-timesyncd.service","state":"disabled"},{"unit_file":"chronyd.service","state":"disabled"}]"#;
const ACTIVE: &str =
    r#"[{"unit":"chronyd.service","load":"loaded","active":"active","sub":"running"}]"#;
const PRIMARY: Provider = PROVIDERS[0];
const ALTERNATE: Provider = PROVIDERS[1];

#[test]
fn file_priority_never_overrides_a_service_in_use() {
    let preferences = order(BTreeMap::from([
        (
            "80-timesync.list".into(),
            "systemd-timesyncd.service\n".into(),
        ),
        (
            "50-chrony.list".into(),
            "# preferred\n chronyd.service \r\nchronyd.service\n".into(),
        ),
    ]))
    .unwrap();
    assert_eq!(preferences, [ALTERNATE, PRIMARY]);
    let idle = Inventory::parse(preferences, FILES, "[]").unwrap();
    assert_eq!(idle.select(None, None), Ok(ALTERNATE));
    assert_eq!(idle.select(Some(PRIMARY), None), Ok(PRIMARY));
    assert_eq!(idle.select(None, Some(true)), Err(E::Custom));
    let active = Inventory::parse(vec![PRIMARY], FILES, ACTIVE).unwrap();
    assert_eq!(active.select(None, Some(true)), Ok(ALTERNATE));
    assert_eq!(active.entries[&ALTERNATE].startup, Some(false));
    assert!(active.entries[&ALTERNATE].running);
    let mixed = Inventory::parse(
        vec![PRIMARY],
        &FILES.replacen("disabled", "enabled", 1),
        ACTIVE,
    )
    .unwrap();
    assert_eq!(mixed.select(None, Some(true)), Err(E::Multiple));
    assert_eq!(mixed.select(Some(ALTERNATE), None), Err(E::Multiple));
}

#[test]
fn partial_duplicate_custom_and_transitional_evidence_cannot_authorize_a_write() {
    for bad in [
        "example.service",
        "-o",
        "chronyd.service --now",
        "/sbin/chronyd",
        "chronyd.service\tother.service",
        "systemd-timesyncd.service # custom",
        "chrony.service",
    ] {
        assert_eq!(
            order(BTreeMap::from([("t.list".into(), bad.into())])),
            Err(E::Custom)
        );
    }
    for files in [
        String::new(),
        FILES.replace("chronyd.service", "systemd-timesyncd.service"),
        FILES.replace("chronyd.service", "new.service"),
        FILES.replace("disabled", "alias"),
        FILES.replace("disabled", "enabled-runtime"),
        FILES.replacen("unit_file", "unknown", 1),
        FILES.replacen("unit_file", r#"unit":"fake","unit_file"#, 1),
    ] {
        assert!(Inventory::parse(vec![PRIMARY], &files, ACTIVE).is_err());
    }
    for active in ["failed", "activation", "deactivating", "inactive"] {
        assert_eq!(
            Inventory::parse(
                vec![PRIMARY],
                FILES,
                &ACTIVE.replace(r#""active":"active""#, &format!(r#""active":"{active}""#))
            ),
            Err(E::Busy)
        );
    }
    assert!(Inventory::parse(vec![PRIMARY], "[]", ACTIVE).is_err());
    assert!(Inventory::parse(vec![PRIMARY], &FILES.replace("disabled", "masked"), ACTIVE).is_err());
    let masked =
        Inventory::parse(vec![PRIMARY], &FILES.replace("disabled", "masked"), "[]").unwrap();
    assert_eq!(masked.select(None, None), Err(E::Missing));
    let custom = Inventory::parse(vec![], FILES, "[]").unwrap();
    assert_eq!(custom.select(None, None), Err(E::Custom));
}

#[test]
fn startup_and_live_changes_have_distinct_exact_inverse_states() {
    let source = Inventory::parse(vec![PRIMARY], FILES, "[]").unwrap();
    let active = source
        .changed(PRIMARY, TimeSyncField::Running, true)
        .unwrap();
    assert_eq!(active.entries[&PRIMARY].startup, Some(false));
    assert_eq!(active.entries[&ALTERNATE], source.entries[&ALTERNATE]);
    assert_eq!(
        active
            .changed(PRIMARY, TimeSyncField::Running, false)
            .unwrap(),
        source
    );
    let enabled = source
        .changed(PRIMARY, TimeSyncField::Startup, true)
        .unwrap();
    assert!(!enabled.entries[&PRIMARY].running);
    assert_eq!(
        enabled
            .changed(PRIMARY, TimeSyncField::Startup, false)
            .unwrap(),
        source
    );
    let no_install =
        Inventory::parse(vec![PRIMARY], &FILES.replace("disabled", "static"), "[]").unwrap();
    assert_eq!(
        no_install.changed(PRIMARY, TimeSyncField::Startup, true),
        Err(E::Changed)
    );
    assert!(
        no_install
            .changed(PRIMARY, TimeSyncField::Running, true)
            .is_ok()
    );
}
