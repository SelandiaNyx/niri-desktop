//! Synthetic systemctl/logind records. Never query the live session manager.
use super::*;

#[test]
fn missing_service_is_distinct_from_failed_or_partial_reads() {
    let absent =
        "Id=dropbear.service\nLoadState=not-found\nActiveState=inactive\nUnitFileState=\nJob=\n";
    let active = "Id=sshd.service\nLoadState=loaded\nActiveState=active\nUnitFileState=disabled\nJob=\nStateChangeTimestampMonotonic=123\nInvocationID=00ffeedd1122334400ffeedd11223344\n";
    let all = format!("{absent}\n{active}");
    let wanted = ["sshd.service", "dropbear.service"];
    let units = parse_units(&all, &wanted).unwrap();
    assert_eq!(units[1], Unit::default());
    assert_eq!(allow_changes(false, &units), Err(Issue::RemoteAccess));
    for bad in [
        String::new(),
        absent.into(),
        active.into(),
        all.replace("=active", "=activating"),
        all.replace("LoadState=loaded", "LoadState=error"),
        all.replace("UnitFileState=disabled", ""),
        all.replace("Id=sshd", "Id=dropbear"),
        all.replace("Id=sshd", "Id=other"),
    ] {
        assert_eq!(parse_units(&bad, &wanted), Err(Issue::Unreadable));
    }
}

#[test]
fn all_sessions_and_socket_activation_are_protected() {
    assert_eq!(allow_changes(true, &[]), Err(Issue::RemoteAccess));
    let enabled = Unit {
        enabled: true,
        ..Unit::default()
    };
    assert_eq!(allow_changes(false, &[enabled]), Err(Issue::RemoteAccess));
    assert_eq!(allow_changes(false, &[Unit::default()]), Ok(()));
    assert_eq!(local_sessions("no\n\nyes\n", 2), Err(Issue::RemoteAccess));
    assert_eq!(local_sessions("no\n", 2), Err(Issue::Unreadable));
    assert_eq!(local_sessions("no\n\nno\n", 2), Ok(()));
    assert_eq!(local_sessions("unknown\n", 1), Err(Issue::Unreadable));
    assert_eq!(session_ids("  c1 100\n 42 101\n").unwrap(), ["c1", "42"]);
    for bad in ["", "--bad id", "1;echo id", "id\u{202e} id"] {
        assert!(session_ids(bad).is_err());
    }
}

#[test]
fn competing_firewall_managers_block_changes() {
    let live = Unit {
        loaded: true,
        running: true,
        enabled: true,
    };
    let missing = Unit::default();
    assert!(
        !select(true, true, &[live, missing, missing])
            .unwrap()
            .conflict
    );
    assert!(select(true, true, &[live, live, missing]).unwrap().conflict);
    assert!(
        select(true, true, &[missing, missing, missing])
            .unwrap()
            .conflict
    );
    let idle = Unit {
        loaded: true,
        ..Unit::default()
    };
    let boot = Unit {
        enabled: true,
        ..idle
    };
    assert_eq!(
        select(true, true, &[idle, boot]).unwrap().backend,
        Some(Backend::Firewalld)
    );
    assert!(
        select(true, false, &[live, missing, live])
            .unwrap()
            .conflict
    );
    assert_eq!(
        select(true, true, &[missing, live, missing])
            .unwrap()
            .backend,
        Some(Backend::Firewalld)
    );
}
