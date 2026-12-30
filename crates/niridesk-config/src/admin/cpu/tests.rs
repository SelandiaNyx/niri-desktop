//! Exercise real journals with synthetic observations only. There is no
//! kernel probe, service bus, installed helper or actual Polkit invocation.

use super::*;
use niridesk_config::{history, proof};
use niridesk_fs::{effective_uid, sockets::SocketWorkspace};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::ErrorKind,
};

fn start() -> (SocketWorkspace, Directory, Reading, Request) {
    let owner = SocketWorkspace::new().unwrap();
    let root = Directory::open(owner.path(), effective_uid()).unwrap();
    let key = Key::Governor(12);
    let old = Reading::from_identity(
        key,
        "a".repeat(64),
        &["schedutil".into(), "performance".into(), "powersave".into()],
        "schedutil",
    )
    .unwrap();
    let req = Request {
        key,
        operation: Operation::Save,
        base: old.version(),
        desired: old.change("powersave").unwrap().version(),
        nonce: proof::new_nonce().unwrap(),
    };
    (owner, root, old, req)
}

#[test]
fn save_and_undo_use_exact_scope_nonce_actor_and_before_image_once() {
    let (_owner, root, old, req) = start();
    let current = RefCell::new(old.clone());
    let writes = Cell::new(0);
    let run = |r: &Request, actor, value| {
        apply(
            &root,
            r,
            actor,
            value,
            |_| Ok(current.borrow().clone()),
            |before, after| {
                assert_eq!(before, &*current.borrow());
                current.replace(after.clone());
                writes.set(writes.get() + 1);
                Ok(())
            },
        )
    };
    for body in [
        None,
        Some("schedutil"),
        Some("performance"),
        Some("powersave\n"),
        Some("../policy8"),
    ] {
        assert!(run(&req, 31, body).is_err())
    }
    // flock attaches to an open file description. Model another process
    // opening the same directory with its own descriptor, as the helper does.
    let other = root.reopen().unwrap();
    let locked = other.lock().unwrap();
    assert!(run(&req, 31, Some("powersave")).is_err());
    drop(locked);
    assert_eq!(writes.get(), 0);
    assert_eq!(run(&req, 31, Some("powersave")).unwrap(), req.desired);
    assert_eq!(current.borrow().current(), "powersave");
    let rollback = Request {
        operation: Operation::Undo,
        base: req.desired.clone(),
        desired: req.base.clone(),
        ..req.clone()
    };
    assert!(run(&rollback, 31, Some("schedutil")).is_err());
    assert!(run(&rollback, 32, None).is_err());
    assert!(
        run(
            &Request {
                nonce: "b".repeat(64),
                ..rollback.clone()
            },
            31,
            None
        )
        .is_err()
    );
    assert!(
        run(
            &Request {
                key: Key::Governor(8),
                ..rollback.clone()
            },
            31,
            None
        )
        .is_err()
    );
    assert_eq!(writes.get(), 1);
    assert_eq!(run(&rollback, 31, None).unwrap(), req.base);
    assert_eq!(*current.borrow(), old);
    assert!(run(&rollback, 31, None).is_err());
    assert_eq!(writes.get(), 2);
}

#[test]
fn short_write_third_value_or_owner_takeover_cannot_claim_success_or_guess_rollback() {
    for event in 0..5 {
        let (_owner, root, old, req) = start();
        let current = RefCell::new(old.clone());
        let writes = Cell::new(0);
        let reads = Cell::new(0);
        let result = apply(
            &root,
            &req,
            31,
            Some("powersave"),
            |_| {
                reads.set(reads.get() + 1);
                if (event == 0 && reads.get() > 1) || (event == 1 && writes.get() > 0) {
                    return Err(changed());
                }
                Ok(current.borrow().clone())
            },
            |_, after| {
                writes.set(writes.get() + 1);
                match event {
                    2 => {
                        current.replace(old.change("performance").unwrap());
                    }
                    3 => {
                        current.replace(after.clone());
                        return Err(ErrorKind::WriteZero.into());
                    }
                    4 => (), // A successful write count alone is not acceptance.
                    _ => {
                        current.replace(after.clone());
                    }
                }
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(writes.get(), usize::from(event != 0));
        let device = root.child(req.key.scope().as_ref(), false, true).unwrap();
        assert!(
            history::latest(&device, &req.key.scope(), 31, &req.desired)
                .unwrap()
                .is_none()
        );
        if event == 2 {
            assert_eq!(current.borrow().current(), "performance")
        }
    }
}

#[test]
fn lost_journal_compensates_only_a_verified_unchanged_success() {
    let (owner, root, old, req) = start();
    let current = RefCell::new(old.clone());
    let writes = Cell::new(0);
    let result = apply(
        &root,
        &req,
        35,
        Some("powersave"),
        |_| Ok(current.borrow().clone()),
        |before, after| {
            assert_eq!(before, &*current.borrow());
            if writes.get() == 0 {
                fs::write(
                    owner.join(req.key.scope()).join("latest.json"),
                    "concurrent",
                )
                .unwrap();
            }
            writes.set(writes.get() + 1);
            current.replace(after.clone());
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(writes.get(), 2);
    assert_eq!(*current.borrow(), old);
}
