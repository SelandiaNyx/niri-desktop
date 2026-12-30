//! Administrative approval is valid for one exact state and caller. No
//! job or text endpoint can reach the helper, even after a race or retry.

use super::super::admin::administer;
use super::*;

fn plan(f: &Fixture, action: QueueAction) -> Plan {
    let list = f.queues();
    let queue = list.queues().iter().find(|q| q.name() == FIRST).unwrap();
    list.plan(queue, action).unwrap()
}

#[test]
fn exact_admin_pause_and_reviewed_resume_only_when_empty() {
    let f = Fixture::new();
    let pause = plan(&f, QueueAction::Pause);
    let req = pause.request();
    assert!(Request::parse(&req.arguments()).as_ref() == Some(req));
    assert_eq!(req.arguments().len(), 3);
    assert!(
        req.arguments()
            .iter()
            .all(|s| !s.contains(FIRST) && !s.contains(USER))
    );
    assert_eq!(administer(&mut f.user(), req, ACTOR), Err(Issue::Account));
    assert_eq!(
        administer(&mut f.root(), req, ACTOR + 1),
        Err(Issue::Changed)
    );
    assert_eq!(administer(&mut f.root(), req, 0), Err(Issue::Account));
    assert!(f.state().changes().is_empty());
    administer(&mut f.root(), req, ACTOR).unwrap();
    assert_eq!(administer(&mut f.root(), req, ACTOR), Err(Issue::Changed));
    let undo = pause.verified(&f.queues()).unwrap().unwrap();
    assert_eq!(undo.action(), QueueAction::Resume);
    assert_eq!(undo.queue().name(), FIRST);
    f.state().printers[0].queued = Some(1);
    assert!(undo.validate(&f.queues()).is_err());
    assert_eq!(
        administer(&mut f.root(), undo.request(), ACTOR),
        Err(Issue::Changed)
    );
    assert_eq!(f.state().changes(), [16]);
    f.state().printers[0].queued = Some(0);
    administer(&mut f.root(), undo.request(), ACTOR).unwrap();
    assert!(undo.verified(&f.queues()).is_ok());
    assert_eq!(f.state().changes(), [16, 17]);
}

#[test]
fn changing_default_tracks_both_queues_without_inventing_an_old_default() {
    let f = Fixture::new();
    f.state().default = Some(SECOND);
    let change = plan(&f, QueueAction::SetDefault);
    assert_eq!(change.previous().unwrap().name(), SECOND);
    assert!(change.can_restore_default());
    f.state().printers[1].revision += 1;
    assert_eq!(
        administer(&mut f.root(), change.request(), ACTOR),
        Err(Issue::Changed)
    );
    assert!(f.state().changes().is_empty());
    let change = plan(&f, QueueAction::SetDefault);
    administer(&mut f.root(), change.request(), ACTOR).unwrap();
    assert_eq!(f.state().default, Some(FIRST));
    let undo = change.verified(&f.queues()).unwrap().unwrap();
    assert_eq!(undo.queue().name(), SECOND);
    administer(&mut f.root(), undo.request(), ACTOR).unwrap();
    assert!(undo.verified(&f.queues()).is_ok());
    assert_eq!(f.state().default, Some(SECOND));
    assert_eq!(f.state().changes(), [0x400a, 0x400a]);

    f.reset();
    f.state().default = None;
    let change = plan(&f, QueueAction::SetDefault);
    assert!(!change.can_restore_default());
    administer(&mut f.root(), change.request(), ACTOR).unwrap();
    assert!(change.verified(&f.queues()).unwrap().is_none());
}

#[test]
fn queue_identity_and_state_bind_the_authorization_wait_but_not_ink_levels() {
    let f = Fixture::new();
    for mutation in 0..12 {
        f.reset();
        let pause = plan(&f, QueueAction::Pause);
        {
            let mut state = f.state();
            let p = &mut state.printers[0];
            match mutation {
                0 => p.name = "Renamed",
                1 => p.uuid = JOB_ID,
                2 => p.state = 4,
                3 => p.queued = Some(1),
                4 => p.revision += 1,
                5 => p.changed += 1,
                6 => p.accepting = false,
                7 => p.queued = None,
                8 => p.number = 2,
                9 => p.number = 3,
                10 => p.number = 0,
                _ => p.temp = true,
            }
        }
        assert!(pause.validate(&f.queues()).is_err());
        assert_eq!(
            administer(&mut f.root(), pause.request(), ACTOR),
            Err(Issue::Changed)
        );
        assert!(f.state().changes().is_empty());
    }
    f.reset();
    let pause = plan(&f, QueueAction::Pause);
    f.state().printers[0].marker = 31;
    assert!(pause.validate(&f.queues()).is_ok());
    let other = Fixture::new();
    assert_eq!(
        administer(&mut other.root(), pause.request(), ACTOR),
        Err(Issue::Changed)
    );
    assert!(other.state().changes().is_empty());
}

#[test]
fn failures_are_scoped_and_ambiguous_operations_are_never_retried() {
    let f = Fixture::new();
    for (fault, expected) in [
        (Fault::Denied, Issue::Denied),
        (Fault::Unchanged, Issue::Unverified),
        (Fault::Truncated, Issue::Unverified),
        (Fault::WrongId, Issue::Unverified),
        (Fault::Redirect, Issue::Unverified),
        (Fault::NoReply, Issue::Unverified),
    ] {
        f.reset();
        f.state().fault = Some((16, fault));
        let pause = plan(&f, QueueAction::Pause);
        assert_eq!(
            administer(&mut f.root(), pause.request(), ACTOR),
            Err(expected)
        );
        assert_eq!(f.state().changes(), [16]);
    }
    f.reset();
    f.state().fault = Some((0x4001, Fault::Denied));
    let list = f.inspect();
    assert_eq!(list.default_issue(), Some(Issue::Denied));
    assert_eq!(
        list.plan(&list.queues()[0], QueueAction::SetDefault).err(),
        Some(Issue::NoDefault)
    );
    assert!(list.plan(&list.queues()[0], QueueAction::Pause).is_ok());
    f.state().fault = Some((0x4002, Fault::Oversized));
    assert_eq!(f.user().queues(ACTOR).err(), Some(Issue::Invalid));
}

#[test]
fn filter_remote_temporary_class_malformed_duplicate_and_misdirected_queues() {
    let f = Fixture::new();
    for mutation in 0..11 {
        f.reset();
        {
            let mut state = f.state();
            let p = &mut state.printers[0];
            match mutation {
                0 => p.uri = Some("ipp://other/printers/Office_Laser-1"),
                1 => p.uri = Some("ipp://localhost:631/printers/Other_Queue"),
                2 => p.uri = Some("ipp://user@localhost/printers/Office_Laser-1"),
                3 => p.flags = 1,
                4 => p.flags = 2,
                5 => p.flags = 0x10000,
                6 => p.flags = 0x1000000,
                7 => p.temp = true,
                8 => p.name = " bad",
                9 => p.uuid = "not-a-uuid",
                _ => p.name = "bad\u{202e}name",
            }
            state.default = Some(p.name);
        }
        let list = f.inspect();
        assert!(list.partial() && list.default_issue().is_some());
        assert_eq!(list.queues().len(), 1);
        assert_eq!(list.queues()[0].name(), SECOND);
        assert!(list.plan(&list.queues()[0], QueueAction::Pause).is_ok());
    }
    for name in [true, false] {
        f.reset();
        if name {
            f.state().printers[0].name = "other_queue";
        } else {
            f.state().printers[0].uuid = SECOND_ID;
        }
        let list = f.inspect();
        assert!(list.partial() && list.queues().is_empty());
    }
    f.reset();
    f.state().printers[0].state = 5;
    f.state().printers[0].reason = "media-jam";
    let list = f.queues();
    assert_eq!(list.queues()[0].state(), State::Stopped);
    assert_eq!(
        list.plan(&list.queues()[0], QueueAction::Resume).err(),
        Some(Issue::Stopped)
    );
}

#[test]
fn new_activity_disarms_only_the_affected_inverse() {
    let f = Fixture::new();
    f.state().default = Some(SECOND);
    let change = plan(&f, QueueAction::SetDefault);
    administer(&mut f.root(), change.request(), ACTOR).unwrap();
    f.state().printers[0].queued = Some(1);
    assert!(change.verified(&f.queues()).unwrap().is_none());
    f.reset();
    let pause = plan(&f, QueueAction::Pause);
    administer(&mut f.root(), pause.request(), ACTOR).unwrap();
    f.state().printers[0].queued = Some(1);
    assert!(pause.verified(&f.queues()).unwrap().is_none());
    let list = f.queues();
    assert!(list.plan(&list.queues()[1], QueueAction::Pause).is_ok());
    assert_eq!(f.state().changes(), [16]);
    assert!(
        !f.state()
            .log
            .iter()
            .any(|(op, user)| user == "root" && matches!(op, 0x4001 | 8 | 9 | 10))
    );
}

#[test]
fn unreadable_revisions_and_unrelated_catalogs_do_not_authorize_actions() {
    let f = Fixture::new();
    f.state().jobs.push(Work::default());
    let old = f.inspect();
    let new = f.inspect();
    assert_eq!(
        new.plan(&old.queues()[0], QueueAction::Pause).err(),
        Some(Issue::Changed)
    );
    assert_eq!(new.cancellation(&old.jobs()[0]).err(), Some(Issue::Changed));
    f.state().printers[0].revision = 0;
    let list = f.inspect();
    assert_eq!(
        list.plan(&list.queues()[0], QueueAction::Pause).err(),
        Some(Issue::Incomplete)
    );
    assert_eq!(
        list.cancellation(&list.jobs()[0]).err(),
        Some(Issue::Incomplete)
    );
    assert!(list.plan(&list.queues()[1], QueueAction::Pause).is_ok());
    assert!(f.state().changes().is_empty());
}
