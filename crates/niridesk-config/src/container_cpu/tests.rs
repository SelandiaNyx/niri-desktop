//! Pure model checks for exact one-control scope, review expiry, undo
//! identity and independent gating. No access to a running kernel or engine.

use super::*;
use identity::Monitor;

fn sample() -> Reading {
    let node = |ino| Stamp {
        dev: 1,
        ino,
        uid: 0,
        gid: 0,
        mode: 0o644,
    };
    let mask = Mask::parse("2-4,6").unwrap();
    let parent = Layer {
        node: node(2),
        effective: mask.clone(),
        mask: Some((node(3), "2-4,6".into())),
        quota: Some((node(4), Quota::parse("300000 150000").unwrap(), 0)),
    };
    let leaf = Layer {
        node: node(5),
        effective: mask,
        mask: Some((node(6), String::new())),
        quota: Some((node(7), Quota::parse("max 80000").unwrap(), 0)),
    };
    Reading {
        key: Key::new(Engine::SystemDocker, &"a".repeat(64), 23).unwrap(),
        boot: b"kernel-a".to_vec(),
        path: "/fixture".into(),
        chain: vec![parent, leaf],
        members: Members::fixture(Monitor::sample(node(9)), 20, false, false, 0),
        writable: true,
        reset: true,
    }
}

#[test]
fn only_a_tighter_live_subset_and_no_other_attribute_changes() {
    let old = sample();
    assert_eq!(old.core_ids(), [2, 3, 4, 6]);
    for raw in ["", "0", "2-4,6", "2-5", "6,4", "4,6-7", "4\n", "2 3"] {
        assert!(
            old.plan(Operation::Save, &Limit::Cores(raw.to_owned()))
                .is_none()
        );
    }
    let request = Limit::Cores("2,6".into());
    let next = old.plan(Operation::Save, &request).unwrap();
    assert_eq!(next.effective(), "2,6");
    assert_eq!(next.parent(), old.effective());
    assert_eq!(next.quota(), old.quota());
    assert_eq!(next.ancestor_cap(), old.ancestor_cap());
    let original = old.original(&request).unwrap();
    assert_eq!(original, Limit::Cores(String::new()));
    assert_eq!(next.plan(Operation::Undo, &original).as_ref(), Some(&old));
    assert!(next.plan(Operation::Save, &original).is_none());
}

#[test]
fn no_empty_reset_capability_keeps_quota_and_explicit_roundtrips_independent() {
    let mut current = sample();
    current.reset = false;
    let set = Limit::Cores("2,6".into());
    assert!(current.protected_inheritance());
    assert!(current.plan(Operation::Save, &set).is_none());
    assert!(
        current
            .plan(Operation::Save, &Limit::Time(Some(40000)))
            .is_some()
    );
    current.chain[1].mask.as_mut().unwrap().1 = "2-4,6".into();
    assert!(!current.protected_inheritance());
    let changed = current.plan(Operation::Save, &set).unwrap();
    assert!(
        changed
            .plan(Operation::Undo, &Limit::Cores(String::new()))
            .is_none()
    );
    assert_eq!(
        changed.plan(Operation::Undo, &current.original(&set).unwrap()),
        Some(current)
    );
}

#[test]
fn quota_tightens_below_shared_cap_keeps_period_and_preserves_existing_affinity() {
    let mut old = sample();
    old.members = Members::fixture(old.members.monitor.clone(), 20, true, true, 0);
    assert!(
        old.plan(Operation::Save, &Limit::Cores("2".into()))
            .is_none()
    );
    for us in [
        None,
        Some(0),
        Some(999),
        Some(160000),
        Some(160001),
        Some(u64::MAX),
    ] {
        assert!(old.plan(Operation::Save, &Limit::Time(us)).is_none());
    }
    let next = old
        .plan(Operation::Save, &Limit::Time(Some(40123)))
        .unwrap();
    assert_eq!(next.quota(), Quota::parse("40123 80000"));
    assert_eq!(next.effective(), old.effective());
    assert!(next.custom_affinity());
    assert!(
        next.plan(Operation::Save, &Limit::Time(Some(50000)))
            .is_none()
    );
    assert_eq!(
        next.plan(Operation::Undo, &Limit::Time(None)).as_ref(),
        Some(&old)
    );
}

#[test]
fn no_widening_while_controller_permission_burst_or_scheduler_support_is_unknown() {
    let old = sample();
    let quota = Limit::Time(Some(40000));
    let set = Limit::Cores("2".into());
    for i in 0..6 {
        let mut state = old.clone();
        match i {
            0 => state.writable = false,
            1 => state.chain[1].quota = None,
            2 => state.chain[1].quota.as_mut().unwrap().2 = 500,
            3 => state.chain[1].quota.as_mut().unwrap().0.uid = 26,
            4 => state.chain[1].quota.as_mut().unwrap().0.mode = 0o444,
            _ => {
                state.members = Members::fixture(state.members.monitor.clone(), 20, true, false, 2)
            }
        }
        assert!(state.plan(Operation::Save, &quota).is_none());
        assert_eq!(state.plan(Operation::Save, &set).is_some(), i != 0);
    }
}

#[test]
fn fresh_census_is_required_but_only_the_same_live_unchanged_leaf_keeps_undo() {
    let old = sample();
    let mut churn = old.clone();
    churn.members = Members::fixture(old.members.monitor.clone(), 20, true, false, 0);
    assert_ne!(churn.version(), old.version());
    assert_eq!(churn.receipt(), old.receipt());
    for i in 0..9 {
        let mut state = old.clone();
        match i {
            0 => state.boot.push(1),
            1 => state.key.id = "b".repeat(64),
            2 => state.key.engine = Engine::UserDocker(2000),
            3 => state.path.push('x'),
            4 => state.chain[0].node.ino += 5,
            5 => state.chain[1].node.ino += 5,
            6 => state.chain[0].quota.as_mut().unwrap().1.micros = Some(300001),
            7 => state.members = Members::fixture(old.members.monitor.clone(), 21, false, false, 0),
            _ => {
                state = old
                    .plan(Operation::Save, &Limit::Time(Some(40000)))
                    .unwrap()
            }
        }
        assert_ne!(state.receipt(), old.receipt());
        assert_ne!(state.version(), old.version());
    }
}
