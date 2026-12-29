//! In-memory clock-service state and scripted single-use transactions.
//! The clock, service manager, user files and Polkit are never contacted.
use super::*;
use std::{cell::Cell, future::ready};

const P: Provider = Provider {
    unit: "chronyd.service",
    package: "chrony",
};
fn inventory() -> Inventory {
    Inventory::parse(
        vec![P],
        r#"[{"unit_file":"chronyd.service","state":"disabled"}]"#,
        "[]",
    )
    .unwrap()
}
fn status(source: &Inventory) -> TimeSyncStatus {
    TimeSyncStatus {
        selection: Ok((source.clone(), P)),
        aggregate: None,
        synchronized: None,
    }
}

#[tokio::test]
async fn changes_during_review_stop_dispatch_and_uncertain_replies_are_never_retried() {
    let old = inventory();
    let expected = old.changed(P, Field::Running, true).unwrap();
    let drift = old.changed(P, Field::Startup, true).unwrap();
    for (case, command, verdict) in [
        ("busy", Ok(Some(1)), Err(E::Changed)),
        ("dismissed", Err(ServiceError::Cancelled), Err(E::Cancelled)),
        ("failed", Err(ServiceError::Denied), Err(E::Unauthorized)),
        ("timeout", Err(ServiceError::Timeout), Err(E::Unconfirmed)),
        ("post-drift", Ok(Some(1)), Err(E::Unconfirmed)),
        ("unchanged", Ok(Some(1)), Err(E::Unconfirmed)),
        ("partial", Err(ServiceError::Cancelled), Err(E::Unconfirmed)),
        ("irreversible", Ok(None), Err(E::NoUndo)),
        ("confirmed", Ok(Some(1)), Ok(1)),
    ] {
        let writes = Cell::new(0);
        let reads = Cell::new(0);
        let (observed, result) = commit(
            P,
            &old,
            &expected,
            || {
                let first = reads.get() == 0;
                reads.set(reads.get() + 1);
                let current = match (first, case) {
                    (true, "busy") | (false, "post-drift") => &drift,
                    (true, _) | (false, "dismissed" | "failed" | "unchanged") => &old,
                    _ => &expected,
                };
                ready(status(current))
            },
            || {
                writes.set(writes.get() + 1);
                ready(command)
            },
        )
        .await;
        assert_eq!(result, verdict, "{case}");
        assert_eq!(writes.get(), usize::from(case != "busy"));
        assert_eq!(reads.get(), 1 + writes.get());
        assert_eq!(observed.synchronized(), None);
        assert_eq!(observed.unit(), Some(P.unit));
    }
}
#[test]
fn aggregate_time_flags_cannot_become_service_authority() {
    let unknown = TimeSyncStatus {
        selection: Err(E::Custom),
        aggregate: Some(true),
        synchronized: Some(false),
    };
    assert_eq!(unknown.value(Field::Running), Some(true));
    assert_eq!(unknown.value(Field::Startup), None);
    assert_eq!(unknown.issue(), Some(E::Custom));
    assert!(unknown.unit().is_none());
    assert_eq!(action(Field::Running, false), Action::Stop);
    assert_eq!(action(Field::Startup, false), Action::Disable);
}

#[test]
fn approval_gate_and_inverse_bind_the_selected_provider_and_both_fields() {
    let prior = inventory();
    let other = Provider {
        unit: "other.service",
        package: "other",
    };
    for field in [Field::Running, Field::Startup] {
        let after = prior.changed(P, field, true).unwrap();
        let old = status(&prior);
        let new = status(&after);
        assert!(matches_selection(&old, P, &prior));
        assert!(!matches_selection(&old, P, &after));
        assert!(!matches_selection(&new, P, &prior));
        assert!(matches_selection(&new, P, &after));
        assert!(!matches_selection(&new, other, &after));
        let unavailable = TimeSyncStatus {
            selection: Err(E::Changed),
            ..new
        };
        assert!(!matches_selection(&unavailable, P, &after));
    }
}
