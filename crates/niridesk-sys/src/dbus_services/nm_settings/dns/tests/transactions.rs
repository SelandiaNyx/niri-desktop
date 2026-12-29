//! Every scenario uses a synthetic manager. A rejected, ambiguous or
//! timed-out submission must never activate another connection or retry.

use super::*;
use std::cell::{Cell, RefCell};
use transaction::{Manager, Observation, execute};

#[derive(Clone, Copy)]
enum Fault {
    None,
    Silent,
    Timeout,
    OtherVersion,
    OtherField,
    ResolverLag,
    Denied,
    Replacement,
}

struct Fake {
    record: RefCell<Observation>,
    reads: Cell<usize>,
    writes: Cell<usize>,
    fault: Fault,
}

fn effective(policy: &DnsPolicy) -> Effective {
    Effective {
        active: [true, true],
        servers: policy
            .ipv4()
            .unwrap()
            .servers()
            .iter()
            .chain(policy.ipv6().unwrap().servers())
            .copied()
            .collect(),
    }
}

impl Fake {
    fn new(fault: Fault) -> Self {
        let policy = inspected(&map());
        let states = [
            Record {
                version: 7,
                policy: policy.clone(),
                blocked: None,
            },
            Record {
                version: 42,
                policy: policy.clone(),
                blocked: None,
            },
        ];
        let review = DnsReview {
            device: device(1),
            states,
            effective: Some(effective(&policy)),
            guard: None,
        };
        Self {
            record: RefCell::new(Observation {
                review,
                maps: [map(), map()],
            }),
            reads: Cell::new(0),
            writes: Cell::new(0),
            fault,
        }
    }

    fn plan(&self, scope: DnsScope) -> DnsChange {
        self.record
            .borrow()
            .review
            .plan(scope, DnsPreset::Quad9)
            .unwrap()
    }
}

fn inspected(settings: &NmSettingsMap) -> DnsPolicy {
    inspect_settings(&device(1), settings).unwrap()
}

impl Manager for Fake {
    async fn observe(&self, _: &DnsDevice) -> Result<Observation, DnsIssue> {
        self.reads.set(self.reads.get() + 1);
        let record = self.record.borrow();
        Ok(Observation {
            review: record.review.clone(),
            maps: record.maps.clone(),
        })
    }

    async fn write(&self, change: &DnsChange, map: &NmSettingsMap) -> Result<(), DnsIssue> {
        self.writes.set(self.writes.get() + 1);
        if matches!(self.fault, Fault::Silent) {
            return Ok(());
        }
        if matches!(self.fault, Fault::Denied) {
            return Err(DnsIssue::Permission);
        }
        let mut current = self.record.borrow_mut();
        let index = change.scope.index();
        assert_eq!(
            change.before.states[index].version,
            current.review.states[index].version
        );
        assert!(policy::untouched(map, &current.maps[index]));
        current.maps[index] = map.clone();
        current.review.states[index].version += 1;
        current.review.states[index].policy = inspected(map);
        if change.scope == DnsScope::Live && !matches!(self.fault, Fault::ResolverLag) {
            current.review.effective = Some(effective(&change.proposal));
        }
        match self.fault {
            Fault::Timeout => return Err(DnsIssue::Timeout),
            Fault::OtherVersion => current.review.states[1 - index].version += 1,
            Fault::OtherField => {
                current.maps[index]
                    .get_mut("custom")
                    .unwrap()
                    .insert("untouched".into(), text("other"));
            }
            Fault::Replacement => current.review.device.owner = ":1.9".into(),
            _ => {}
        }
        Ok(())
    }
}

#[tokio::test]
async fn exact_device_switches_one_dimension_and_restores_custom_values() {
    for scope in DnsScope::ALL {
        let manager = Fake::new(Fault::None);
        let plan = manager.plan(scope);
        let old = plan.before.clone();
        let first = execute(&manager, plan).await.unwrap();
        assert!(first.effective_matches);
        assert!(first.observed.policy(scope) != old.policy(scope));
        assert!(first.observed.policy(scope.other()) == old.policy(scope.other()));
        assert_eq!(manager.writes.get(), 1);
        let restore = first.undo.unwrap();
        assert!(first.observed.accepts(&restore));
        let second = execute(&manager, restore).await.unwrap();
        assert!(second.observed.policy(scope) == old.policy(scope));
        assert!(second.observed.policy(scope.other()) == old.policy(scope.other()));
        assert_eq!(manager.writes.get(), 2);
    }
}

#[tokio::test]
async fn stale_target_version_permissions_or_extra_session_reject_before_writing() {
    for scope in DnsScope::ALL {
        for edit in 0..11 {
            let manager = Fake::new(Fault::None);
            let plan = manager.plan(scope);
            {
                let current = &mut manager.record.borrow_mut().review;
                match edit {
                    0 => current.device.bus.push('2'),
                    1 => current.device.owner.push('2'),
                    2 => current.device.profile.push('2'),
                    3 => current.device.device.push('2'),
                    4 => current.device.active.push('2'),
                    5 => current.device.uuid.push('2'),
                    6 => current.states[0].version += 1,
                    7 => current.states[1].version += 1,
                    8 => current.guard = Some(DnsIssue::Remote),
                    9 => current.states[scope.index()].blocked = Some(DnsIssue::Permission),
                    _ => current.effective = None,
                }
            }
            assert!(execute(&manager, plan).await.is_err());
            assert_eq!(manager.writes.get(), 0);
        }
    }
}

#[tokio::test]
async fn uncertain_writes_are_read_back_once_or_bounded_without_replay() {
    for fault in [
        Fault::Silent,
        Fault::OtherField,
        Fault::OtherVersion,
        Fault::Timeout,
        Fault::Denied,
        Fault::Replacement,
    ] {
        let manager = Fake::new(fault);
        let result = execute(&manager, manager.plan(DnsScope::Live)).await;
        let error = match fault {
            Fault::Denied => DnsIssue::Permission,
            Fault::Timeout => DnsIssue::Timeout,
            _ => DnsIssue::Unverified,
        };
        assert!(matches!(result,Err(e) if e==error));
        assert_eq!(manager.writes.get(), 1);
        assert!((2..=4).contains(&manager.reads.get()));
    }
}

#[tokio::test]
async fn an_applied_policy_with_stale_resolvers_is_not_a_verified_live_change() {
    let manager = Fake::new(Fault::ResolverLag);
    let result = execute(&manager, manager.plan(DnsScope::Live))
        .await
        .unwrap();
    assert!(!result.effective_matches);
    assert!(result.undo.is_some());
    assert_eq!(manager.writes.get(), 1);
}

#[tokio::test]
async fn undo_rejects_even_a_same_name_replacement() {
    let manager = Fake::new(Fault::None);
    let result = execute(&manager, manager.plan(DnsScope::Saved))
        .await
        .unwrap();
    manager.record.borrow_mut().review.device = device(2);
    assert!(matches!(
        execute(&manager, result.undo.unwrap()).await,
        Err(DnsIssue::Changed)
    ));
    assert_eq!(manager.writes.get(), 1);
}
