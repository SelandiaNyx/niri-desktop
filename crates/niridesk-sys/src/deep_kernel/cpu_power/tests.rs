//! Check the user's runtime history and cancellation with a fake helper and
//! a synthetic policy. No real CPU endpoint or authority is ever consulted.

use super::*;
use crate::polkit::PkexecError;
use niridesk_config::{cpu::Reading, proof::Operation};
use niridesk_fs::sockets::SocketWorkspace;
use std::{
    cell::RefCell,
    fs,
    future::ready,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn fixture() -> (SocketWorkspace, Session, Reading) {
    let dir = SocketWorkspace::new().unwrap();
    let session = Session::at(dir.path().to_owned(), Kind::Cpu).unwrap();
    let reading = Reading::from_identity(
        Key::Preference(11),
        "a".repeat(64),
        &["power".into(), "balance_power".into(), "performance".into()],
        "power",
    )
    .unwrap();
    (dir, session, reading)
}

#[tokio::test]
async fn a_real_receipt_follows_only_an_exact_readback_and_undo_sends_no_value() {
    let (_dir, session, old) = fixture();
    let current = RefCell::new(old.clone());
    let inspect = |key| {
        assert_eq!(key, old.key());
        ready(Ok(current.borrow().clone()))
    };
    let action = Action::load(old.clone(), session.clone()).unwrap();
    assert!(action.proposed(&Selection::Undo).is_none());
    let next = old.change("balance_power").unwrap();
    let selection = Selection::Preset(next.current().into());
    action
        .submit(selection, inspect, |request, body, _| {
            assert_eq!(request.operation, Operation::Save);
            assert_eq!(request.key, old.key());
            assert_eq!(body.as_deref(), Some("balance_power"));
            assert_eq!(request.desired, next.version());
            current.replace(next.clone());
            ready(Ok(request.desired))
        })
        .await
        .unwrap();
    let saved = Action::load(next.clone(), session.clone()).unwrap();
    assert_eq!(saved.proposed(&Selection::Undo).as_deref(), Some("power"));
    assert!(
        Action::load(old.clone(), session.clone())
            .unwrap()
            .proposed(&Selection::Undo)
            .is_none()
    );
    saved
        .submit(Selection::Undo, inspect, |request, body, _| {
            assert_eq!(request.operation, Operation::Undo);
            assert!(body.is_none());
            assert_eq!(request.desired, old.version());
            current.replace(old.clone());
            ready(Ok(request.desired))
        })
        .await
        .unwrap();
    assert_eq!(*current.borrow(), old);
    assert!(
        Action::load(old, session)
            .unwrap()
            .proposed(&Selection::Undo)
            .is_none()
    );
}

#[tokio::test]
async fn a_missing_receipt_wrong_value_or_stale_review_never_succeeds() {
    for case in 0..4 {
        let (_dir, session, old) = fixture();
        let next = old.change("balance_power").unwrap();
        let current = RefCell::new(if case == 0 { next.clone() } else { old.clone() });
        let action = Action::load(old.clone(), session.clone()).unwrap();
        let result = action
            .submit(
                Selection::Preset(next.current().into()),
                |_| ready(Ok(current.borrow().clone())),
                |req, _, _| {
                    assert_ne!(case, 0);
                    if case == 1 {
                        return ready(Err(Issue::Cancelled));
                    }
                    if case == 2 {
                        current.replace(next.clone());
                        return ready(Ok("wrong".into()));
                    }
                    ready(Ok(req.desired)) // No matching hardware change.
                },
            )
            .await;
        assert_eq!(
            result,
            Err(match case {
                0 => Issue::Changed,
                1 => Issue::Cancelled,
                _ => Issue::Unconfirmed,
            })
        );
        assert!(
            session
                .latest(&next.key().scope(), &next.version())
                .unwrap()
                .is_none()
        )
    }
}

#[tokio::test]
async fn losing_the_page_or_swapping_the_session_vetoes_the_commit_frame() {
    let (dir, session, old) = fixture();
    let action = Action::load(old.clone(), session.clone()).unwrap();
    let active = Arc::new(AtomicBool::new(true));
    let scope = old.key().scope();
    let stamp = session.journal(&scope, true).unwrap().identity().unwrap();
    assert!(
        action
            .ready(&active, stamp, |_| ready(Ok(old.clone())))
            .await
    );
    assert!(
        !action
            .ready(&active, stamp, |_| {
                active.store(false, Ordering::Release);
                ready(Ok(old.clone()))
            })
            .await
    );
    assert_eq!(
        action.apply(Selection::Undo, active.clone()).await,
        Err(Issue::Cancelled)
    );
    active.store(true, Ordering::Release);
    let path = dir.join("niridesk/cpu").join(scope);
    fs::rename(&path, dir.join("old")).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(!action.ready(&active, stamp, |_| ready(Ok(old))).await);
}

#[test]
fn helper_diagnostics_and_authentication_outcomes_are_never_conflated() {
    for (code, expected) in [
        (126, Issue::Cancelled),
        (127, Issue::Denied),
        (2, Issue::InvalidSelection),
        (4, Issue::Changed),
        (5, Issue::Denied),
        (6, Issue::Unconfirmed),
        (1, Issue::Unconfirmed),
    ] {
        assert_eq!(
            change::authorization(PkexecError::from_exit(code, "private\n\u{202e}diagnostic")),
            expected
        )
    }
    assert_eq!(
        change::authorization(PkexecError::NotFound),
        Issue::NoHelper
    );
}

#[test]
fn no_helper_or_session_cannot_grant_a_write_even_for_an_advertised_choice() {
    let (_dir, session, reading) = fixture();
    let control = Control {
        key: reading.key(),
        current: Some(reading.current().into()),
        choices: vec!["power".into(), "balance_power".into()],
        action: Ok(reading.clone()),
    };
    let settings = Inventory {
        policies: vec![Policy {
            id: 11,
            driver: "demo".into(),
            online: vec![11],
            related: vec![11],
            governor: Control {
                key: Key::Governor(11),
                current: Some("powersave".into()),
                choices: vec![],
                action: Err(Block::CoupledPreference),
            },
            preference: Some(control),
            boost: None,
        }],
        global: vec![],
        partial: false,
        online: vec![11],
        present: vec![11],
        offline_policies: vec![],
    };
    let report = Report::from_inventory(settings.clone(), false, Some(session));
    assert_eq!(report.action(reading.key()).err(), Some(Issue::NoHelper));
    assert_eq!(
        report.action(Key::Governor(11)).err(),
        Some(Issue::Blocked(Block::CoupledPreference))
    );
    let report = Report::from_inventory(settings, true, None);
    assert_eq!(report.action(reading.key()).err(), Some(Issue::NoSession));
}
