//! Deterministic protocol and state fixtures only. No kernel writes, Android
//! session, helper installation, Polkit request or live process search.

use super::*;
use crate::priority::AUTH_TIMEOUT_MS;
use wire::Request;

pub(super) fn sample(app: bool) -> Snapshot {
    let scope = Scope {
        parent: Mask::parse("0-3,8-9").unwrap(),
        configured: None,
        effective: Mask::parse("0-3,8-9").unwrap(),
        allows_inheritance: true,
    };
    let mut s = Snapshot {
        target: Target::Container,
        boot: "test-boot-01".into(),
        group: 74,
        init: 302,
        scope,
        uid: 0,
        tasks: vec![],
    };
    if app {
        s.target = Target::package("org.Example.app").unwrap();
        s.uid = 10435;
        s.tasks = vec![
            Task {
                leader: 1459,
                host: 1459,
                guest: 12,
                key: 948,
                mask: Mask::parse("0-1").unwrap(),
            },
            Task {
                leader: 1459,
                host: 1511,
                guest: 16,
                key: 952,
                mask: Mask::parse("2,8-9").unwrap(),
            },
        ];
    }
    s
}

#[test]
fn only_canonical_masks_fit_and_unavailable_cores_are_not_silently_removed() {
    for good in ["0", "0-3,7,9-13", "7,23", "11-25"] {
        assert_eq!(Mask::parse(good).unwrap().text(), good);
    }
    for bad in [
        "",
        "00",
        "1-1",
        "-1",
        "1-0",
        "1,1",
        "1-2,2",
        "1-4294967295",
        "1; id",
        "0\n1",
        "1,",
        "2/4",
    ] {
        assert!(Mask::parse(bad).is_err(), "{bad}");
    }
    let current = sample(false);
    for invalid in [vec![], vec![0, 7], vec![1, 1], vec![1, 0], vec![u32::MAX]] {
        assert_eq!(
            current.change(Some(&invalid)).unwrap_err(),
            Error::Restricted
        );
    }
}

#[test]
fn container_distinguishes_inherit_from_explicit_all_and_can_undo_both() {
    let s = sample(false);
    assert!(s.inherited());
    assert_eq!(s.change(None).unwrap_err(), Error::Unchanged);
    let pin = s.change(Some(s.allowed())).unwrap();
    assert!(!pin.after().inherited());
    assert_eq!(pin.after().undo(&pin.undo_record()).unwrap().after(), &s);
    let reset = pin.after().change(None).unwrap();
    assert_eq!(reset.after(), &s);
    assert_eq!(s.undo(&reset.undo_record()).unwrap().after(), pin.after());
}

#[test]
fn protected_inheritance_rejects_both_directions_even_for_an_older_client_or_receipt() {
    let inherited = sample(false);
    let explicit = inherited.change(Some(inherited.allowed())).unwrap();
    let reset = explicit.after().change(None).unwrap();
    for (requested, inverse) in [(&explicit, &reset), (&reset, &explicit)] {
        let mut now = requested.before().clone();
        now.scope.allows_inheritance = false;
        assert!(!now.can_reset());
        let ids = now.inherited().then_some(now.allowed());
        assert_eq!(now.change(ids).unwrap_err(), Error::Inheritance);
        assert_eq!(
            now.undo(&inverse.undo_record()).unwrap_err(),
            Error::Inheritance
        );
        let mut args = requested.helper_args();
        args[1] = "10".into();
        let request = Request::decode(&args, 11).unwrap();
        assert_eq!(request.plan(&now).unwrap_err(), Error::Inheritance);
    }
}

#[test]
fn explicit_lists_and_app_resets_still_round_trip_when_cgroup_reset_is_unavailable() {
    let base = sample(false);
    let mut explicit = base.change(Some(&[0, 1])).unwrap().after;
    explicit.scope.allows_inheritance = false;
    let other = explicit.change(Some(&[1])).unwrap();
    assert_eq!(
        other.after().undo(&other.undo_record()).unwrap().after(),
        &explicit
    );
    let mut app = sample(true);
    app.scope.allows_inheritance = false;
    assert!(app.can_reset());
    let all = app.change(None).unwrap();
    assert_eq!(all.after().selected(), app.allowed());
    assert_eq!(all.after().undo(&all.undo_record()).unwrap().after(), &app);
}

#[test]
fn exact_package_and_heterogeneous_affinity_round_trip() {
    for bad in [
        "",
        "@",
        "pkg",
        "org.a:renderer",
        "org.1x",
        "org..a",
        "org.应用",
        "a.b/c",
        "a.b\n",
        "a.b ",
    ] {
        assert_eq!(Target::package(bad), Err(Error::Invalid));
    }
    let old = sample(true);
    assert_eq!(old.target().name(), "org.Example.app");
    assert_eq!(old.thread_count(), 2);
    assert_eq!(old.selected(), [0, 1, 2, 8, 9]);
    assert!(old.mixed());
    let change = old.change(Some(&[8, 9])).unwrap();
    assert!(!change.after().mixed());
    assert_eq!(change.after().selected(), [8, 9]);
    let reverse = change.after().undo(&change.undo_record()).unwrap();
    assert_eq!(reverse.after(), &old);
    let mut encoded = reverse.helper_args();
    encoded[1] = "17".into();
    let req = Request::decode(&encoded, 18).unwrap();
    assert_eq!(req.plan(change.after()).unwrap().after(), &old);
    assert_eq!(req.plan(&old).unwrap_err(), Error::Changed);
}

#[test]
fn stale_restarts_namespace_changes_cpu_hotplug_or_new_threads_invalidate_undo_and_apply() {
    let old = sample(true);
    let change = old.change(Some(&[1])).unwrap();
    let mut args = change.helper_args();
    args[1] = "100".into();
    let req = Request::decode(&args, 100).unwrap();
    let mutate: [fn(&mut Snapshot); 9] = [
        |s| s.boot.push('x'),
        |s| s.group += 1,
        |s| s.init += 1,
        |s| s.uid += 1,
        |s| s.tasks[1].key += 1,
        |s| s.tasks[0].guest += 1,
        |s| s.scope.parent.0.push(10),
        |s| s.tasks.clear(),
        |s| s.tasks[0].mask.0.push(8),
    ];
    for alter in mutate {
        let mut stale = old.clone();
        alter(&mut stale);
        assert_eq!(req.plan(&stale).unwrap_err(), Error::Changed);
        let mut changed = change.after().clone();
        alter(&mut changed);
        assert_eq!(
            changed.undo(&change.undo_record()).unwrap_err(),
            Error::Changed
        );
    }
}

#[test]
fn reject_extra_arguments_expired_prompts_pid_injection_and_clipped_restore() {
    let old = sample(true);
    let change = old.change(Some(&[1])).unwrap();
    let mut args = change.helper_args();
    args[1] = "10".into();
    assert!(Request::decode(&args, 9).is_err());
    assert!(Request::decode(&args, 10 + AUTH_TIMEOUT_MS).is_err());
    assert!(Request::decode(&args[..4], 10).is_err());
    let mut extra = args.clone();
    extra.push("-1".into());
    assert!(Request::decode(&extra, 10).is_err());
    for (i, bad) in [
        (0, "waydroid-v0"),
        (1, "+10"),
        (2, "12"),
        (2, "/proc"),
        (2, "org.X"),
        (3, "pid=55"),
        (4, "1"),
        (4, "1/1/1"),
        (4, "2/10"),
        (4, "1/1;cmd"),
        (4, "1,2/3"),
    ] {
        let mut evil = args.clone();
        evil[i] = bad.into();
        assert!(
            Request::decode(&evil, 10)
                .and_then(|req| req.plan(&old))
                .is_err(),
            "{bad}"
        );
    }
    assert!(run_authorized(&[]).is_err());
}

#[test]
fn scheduler_error_codes_are_bounded_and_purpose_specific() {
    for code in 0..=255 {
        if let Some(e) = Error::from_code(code) {
            assert_eq!(i32::from(e.code()), code);
            assert!((20..=33).contains(&code));
        } else {
            assert!(!(20..=33).contains(&code));
        }
    }
}
