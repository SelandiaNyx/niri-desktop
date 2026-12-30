//! Verify the owner, job incarnation, local destination and final state.
//! Only a synthetic cancellation can be emitted. No test prints a page.

use super::*;
use std::time::{Duration, Instant};

fn selection(f: &Fixture) -> Cancellation {
    let list = f.inspect();
    assert_eq!(list.jobs().len(), 1);
    list.cancellation(&list.jobs()[0]).unwrap()
}

fn expires() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn own_active_jobs_recheck_and_read_back_cancellation_unprivileged() {
    let f = Fixture::new();
    for state in 3..=6 {
        f.reset();
        f.state().jobs.push(Work {
            state,
            ..Work::default()
        });
        let cancel = selection(&f);
        assert_eq!(cancel.job().id(), 41);
        assert_eq!(cancel.job().queue(), FIRST);
        assert_eq!(cancel.on(&mut f.root(), expires()), Err(Issue::Account));
        assert_eq!(
            cancel.on(&mut f.user(), Instant::now()),
            Err(Issue::Changed)
        );
        assert!(f.state().changes().is_empty());
        cancel.on(&mut f.user(), expires()).unwrap();
        assert_eq!(f.state().changes(), [8]);
        assert_eq!(f.state().jobs[0].state, 7);
        assert!(f.state().log.iter().all(|(_, user)| user == USER));
        assert!(cancel.on(&mut f.user(), expires()).is_err());
        assert_eq!(f.state().changes(), [8]);
    }
}

#[test]
fn competing_owners_reused_ids_moved_jobs_and_completed_documents_fail_closed() {
    let f = Fixture::new();
    for mutation in 0..9 {
        f.reset();
        f.state().jobs.push(Work::default());
        let cancel = selection(&f);
        {
            let mut state = f.state();
            let work = &mut state.jobs[0];
            match mutation {
                0 => work.owner = "bob",
                1 => work.uuid = SECOND_ID,
                2 => work.state = 5,
                3 => work.created += 1,
                4 => work.state = 9,
                5 => work.printer = SECOND,
                6 => work.uri = Some("ipp://remote/jobs/41"),
                7 => state.printers[0].revision += 1,
                _ => state.printers[0].uuid = JOB_ID,
            }
        }
        assert!(cancel.on(&mut f.user(), expires()).is_err());
        assert!(f.state().changes().is_empty());
    }
}

#[test]
fn no_unrelated_title_owner_history_or_invalid_job_is_projected() {
    let f = Fixture::new();
    for work in [
        Work {
            owner: "bob",
            ..Work::default()
        },
        Work {
            id: 0,
            ..Work::default()
        },
        Work {
            id: u32::MAX,
            ..Work::default()
        },
        Work {
            uuid: "",
            ..Work::default()
        },
        Work {
            state: 7,
            ..Work::default()
        },
        Work {
            state: 9,
            ..Work::default()
        },
        Work {
            uri: Some("ipp://localhost/jobs/0141"),
            ..Work::default()
        },
        Work {
            uri: Some("ipp://localhost/jobs/41?next=foreign"),
            ..Work::default()
        },
        Work {
            printer: "not-configured",
            ..Work::default()
        },
    ] {
        f.reset();
        f.state().jobs.push(work);
        let list = f.inspect();
        assert!(list.jobs().is_empty() && list.job_issue().is_some());
        assert_eq!(list.queues().len(), 2);
    }
    f.reset();
    f.state().jobs = vec![
        Work::default(),
        Work {
            owner: "bob",
            uuid: SECOND_ID,
            ..Work::default()
        },
    ];
    assert!(f.inspect().jobs().is_empty());
    f.reset();
    f.state().jobs = vec![
        Work::default(),
        Work {
            owner: "bob",
            id: 42,
            uuid: SECOND_ID,
            ..Work::default()
        },
    ];
    let list = f.inspect();
    assert_eq!(list.jobs().len(), 1);
    assert_eq!(list.job_issue(), Some(Issue::Incomplete));
    f.state().fault = Some((10, Fault::Denied));
    let list = f.inspect();
    assert_eq!(list.job_issue(), Some(Issue::Denied));
    assert!(list.plan(&list.queues()[0], QueueAction::Pause).is_ok());
}

#[test]
fn disappearing_or_unchanged_jobs_never_count_as_cancelled() {
    let f = Fixture::new();
    for fault in [
        Fault::Vanish,
        Fault::Unchanged,
        Fault::WrongId,
        Fault::NoReply,
    ] {
        f.reset();
        f.state().jobs.push(Work::default());
        f.state().fault = Some((8, fault));
        let cancel = selection(&f);
        assert_eq!(cancel.on(&mut f.user(), expires()), Err(Issue::Unverified));
        assert_eq!(f.state().changes(), [8]);
    }
}
