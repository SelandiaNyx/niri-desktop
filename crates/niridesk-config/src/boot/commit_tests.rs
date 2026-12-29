//! In-memory firmware and device images with private, real transaction
//! receipts. No unit test opens an actual boot volume, variable or helper.

use super::*;
use crate::boot::{Entry, VERSION};
use crate::{history, proof};
use std::{
    cell::{Cell, RefCell},
    fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
};

struct Store(PathBuf, Directory);
impl Store {
    fn new() -> Self {
        let path = std::env::temp_dir().join(proof::new_nonce().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let dir = Directory::open(&path, niridesk_fs::effective_uid()).unwrap();
        Self(path, dir)
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn image(saved: Option<&str>) -> Image {
    let entry = |id: &str| Entry {
        id: id.into(),
        title: "Shared title".into(),
        linux: "/vmlinuz".into(),
        initrds: vec!["/initrd".into()],
        version: None,
    };
    Image {
        root: "/simulated".into(),
        entries: vec![entry("stable.conf"), entry("fallback.conf")],
        selected: "stable.conf".into(),
        fallback: Some("stable.conf".into()),
        default: saved.map(str::to_owned),
        stamp: saved.map(|_| "first".into()),
        facts: "f".repeat(64),
        assets: Vec::new(),
    }
}
fn select(baseline: &Image) -> Request {
    Request {
        operation: Operation::Save,
        base: baseline.version(),
        desired: baseline.goal(Some("fallback.conf")),
        nonce: proof::new_nonce().unwrap(),
        seal: "e".repeat(64),
        issued: Request::tick(),
    }
}
fn seal(_image: &Image) -> Checked<String> {
    Ok("e".repeat(64))
}

#[test]
fn independent_actor_receipts_restore_literal_and_absent_overrides() {
    for initial in [None, Some("stable.conf")] {
        let state = Store::new();
        let device = RefCell::new(image(initial));
        let mut req = select(&device.borrow());
        let run = |request: &Request, actor| {
            commit(
                &state.1,
                actor,
                request,
                || Ok(device.borrow().clone()),
                seal,
                |id| {
                    device.replace(image(id));
                    Ok(())
                },
            )
        };
        let installed = run(&req, 10).unwrap();
        assert_eq!(device.borrow().saved(), Some("fallback.conf"));
        assert_eq!(installed, device.borrow().version());
        assert!(
            history::latest(&state.1, SCOPE, 10, &installed)
                .unwrap()
                .is_some()
        );
        req.operation = Operation::Undo;
        req.base = installed;
        req.desired = device.borrow().goal(initial);
        assert!(run(&req, 11).is_err());
        let mut crossed = req.clone();
        crossed.nonce = proof::new_nonce().unwrap();
        assert!(run(&crossed, 10).is_err());
        crossed = req.clone();
        crossed.seal = "a".repeat(64);
        assert!(run(&crossed, 10).is_err());
        assert_eq!(device.borrow().saved(), Some("fallback.conf"));
        let restored = run(&req, 10).unwrap();
        assert_eq!(device.borrow().saved(), initial);
        assert!(
            history::latest(&state.1, SCOPE, 10, &restored)
                .unwrap()
                .is_none()
        );
        assert!(run(&req, 10).is_err());
    }
}

#[test]
fn authorization_gap_mount_replacement_and_receipt_races_prevent_dispatch() {
    for case in [
        "authorization",
        "stamp",
        "asset",
        "final",
        "expired",
        "new-target",
        "clear",
        "changed-boot",
    ] {
        let state = Store::new();
        let before = image(Some("stable.conf"));
        let mut req = select(&before);
        if case == "expired" {
            req.issued = -1;
        }
        if case == "new-target" {
            req.desired = before.goal(Some("unapproved.conf"));
        }
        if case == "clear" {
            req.desired = before.goal(None);
        }
        let reads = Cell::new(0);
        let result = commit(
            &state.1,
            10,
            &req,
            || {
                let mut current = before.clone();
                match case {
                    "authorization" => current = image(Some("fallback.conf")),
                    "stamp" => current.stamp = Some("replacement".into()),
                    "final" if reads.get() == 1 => current.facts = "new mount".into(),
                    "changed-boot" => current.facts = "another device and boot".into(),
                    _ => {}
                }
                reads.set(reads.get() + 1);
                Ok(current)
            },
            |im| {
                if case == "asset" {
                    Ok("a".repeat(64))
                } else {
                    seal(im)
                }
            },
            |_| panic!("stale {case} was dispatched"),
        );
        assert_eq!(
            result.unwrap_err().kind(),
            ErrorKind::AlreadyExists,
            "{case}"
        );
    }
}

#[test]
fn failed_or_uncertain_writes_are_not_replayed_or_approved() {
    for failure in ["writer", "same", "different", "missing", "sealed", "late"] {
        let state = Store::new();
        let before = image(None);
        let request = select(&before);
        let writes = Cell::new(0);
        let checks = Cell::new(0);
        let result = commit(
            &state.1,
            10,
            &request,
            || {
                if writes.get() == 0 || failure == "same" {
                    return Ok(before.clone());
                }
                let mut actual = image(Some("fallback.conf"));
                checks.set(checks.get() + 1);
                match failure {
                    "different" => actual.facts = "other".into(),
                    "missing" => return Err(Issue::Firmware),
                    "late" if checks.get() > 1 => actual.stamp = Some("another writer".into()),
                    _ => {}
                }
                Ok(actual)
            },
            |im| {
                if failure == "sealed" && writes.get() == 1 {
                    Ok("a".repeat(64))
                } else {
                    seal(im)
                }
            },
            |id| {
                assert_eq!(id, Some("fallback.conf"));
                writes.set(writes.get() + 1);
                if failure == "writer" {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Other);
        assert_eq!(writes.get(), 1);
        let actual = image(Some("fallback.conf"));
        assert!(
            history::latest(&state.1, SCOPE, 10, &actual.version())
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn request_is_exact_age_limited_and_has_no_user_path_or_entry() {
    let req = select(&image(None));
    let args = req.arguments();
    assert_eq!(args[0], VERSION);
    assert_eq!(Request::parse(&args), Some(req.clone()));
    assert!(req.timely(req.issued));
    assert!(!req.timely(req.issued + 70));
    assert!(!req.timely(req.issued - 1));
    for (index, value) in [
        (0, "live-v1"),
        (1, "set-default"),
        (2, "/boot"),
        (3, "*.conf"),
        (4, ""),
        (5, "+9.x"),
        (5, "@saved"),
    ] {
        let mut other = args.clone();
        other[index] = value.into();
        assert!(Request::parse(&other).is_none());
    }
    let mut extra = args.to_vec();
    extra.push("another".into());
    assert!(Request::parse(&extra).is_none());
}
