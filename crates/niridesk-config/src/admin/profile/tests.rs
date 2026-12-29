//! Private journal fixtures and simulated controllers. No installed helper,
//! PKEXEC_UID environment, kernel nodes or system services are consulted.

use super::*;
use niridesk_config::proof;
use std::{
    cell::{Cell, RefCell},
    fs,
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
};

fn initial() -> Reading {
    Reading::from_identity(
        Key::new("platform-profile-7").unwrap(),
        "a".repeat(64),
        "low-power balanced turbo-x",
        "balanced",
    )
    .unwrap()
}

fn private(test: impl FnOnce(&Directory)) {
    let root = std::env::temp_dir().join(proof::new_nonce().unwrap());
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let dir = Directory::open(&root, niridesk_fs::effective_uid()).unwrap();
    test(&dir);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn exact_authorized_controller_then_restore_verbatim_once() {
    private(|dir| {
        let first = initial();
        let after = first.change("turbo-x").unwrap();
        let mut req = Request {
            key: first.key(),
            base: first.version(),
            desired: after.version(),
            operation: Operation::Save,
            nonce: proof::new_nonce().unwrap(),
        };
        let current = RefCell::new(first.clone());
        let count = Cell::new(0);
        let run = |req: &Request, actor, text| {
            apply(
                dir,
                req,
                actor,
                text,
                |_| Ok(current.borrow().clone()),
                |old, next| {
                    assert_eq!(*current.borrow(), *old);
                    count.set(count.get() + 1);
                    current.replace(next.clone());
                    Ok(())
                },
            )
        };
        for text in [
            None,
            Some(""),
            Some("custom"),
            Some("turbo-x\n"),
            Some("balanced"),
            Some("low-power"),
        ] {
            assert!(run(&req, 1001, text).is_err());
        }
        req.desired = first.change("low-power").unwrap().version();
        assert!(run(&req, 1001, Some("turbo-x")).is_err());
        req.desired = after.version();
        assert_eq!(count.get(), 0);
        assert_eq!(run(&req, 1001, Some("turbo-x")).unwrap(), req.desired);
        assert_eq!(*current.borrow(), after);
        assert!(run(&req, 1001, Some("turbo-x")).is_err());
        let mut undo = Request {
            key: req.key,
            base: req.desired,
            desired: req.base,
            operation: Operation::Undo,
            nonce: proof::new_nonce().unwrap(),
        };
        assert!(run(&undo, 1001, None).is_err());
        undo.nonce = req.nonce;
        assert!(run(&undo, 1001, Some("balanced")).is_err());
        assert!(run(&undo, 1002, None).is_err());
        assert_eq!(count.get(), 1);
        run(&undo, 1001, None).unwrap();
        assert_eq!(*current.borrow(), first);
        assert!(run(&undo, 1001, None).is_err());
        assert_eq!(count.get(), 2);
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Fault {
    SiblingChanged,
    Unplugged,
    ExternalAfter,
    Refused,
    Journal,
}

#[test]
fn third_values_or_external_changes_never_receive_an_inverse_write() {
    for fault in [
        Fault::SiblingChanged,
        Fault::Unplugged,
        Fault::ExternalAfter,
        Fault::Refused,
        Fault::Journal,
    ] {
        let old = initial();
        let next = old.change("turbo-x").unwrap();
        let current = RefCell::new(old.clone());
        let writes = Cell::new(0);
        let result = hardware::commit(
            &old,
            &next,
            || Ok(current.borrow().clone()),
            |before, desired| {
                assert_eq!(*current.borrow(), *before);
                writes.set(writes.get() + 1);
                let result = match fault {
                    Fault::SiblingChanged => before.change("low-power").unwrap(),
                    Fault::Unplugged => Reading::from_identity(
                        before.key(),
                        "c".repeat(64),
                        "balanced turbo-x",
                        "turbo-x",
                    )
                    .unwrap(),
                    _ => desired.clone(),
                };
                current.replace(result);
                if fault == Fault::Refused {
                    return Err(invalid());
                }
                Ok(())
            },
            || {
                if fault == Fault::ExternalAfter {
                    current.replace(old.change("low-power").unwrap());
                }
                Err(invalid())
            },
        );
        if fault == Fault::Journal {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
            assert_eq!(writes.get(), 2);
            assert_eq!(*current.borrow(), old);
        } else {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::Other);
            assert_eq!(writes.get(), 1);
        }
    }
}

#[test]
fn policy_takeover_before_dispatch_is_a_clean_rejection() {
    private(|dir| {
        let old = initial();
        let request = Request {
            key: old.key(),
            operation: Operation::Save,
            base: old.version(),
            desired: old.change("low-power").unwrap().version(),
            nonce: proof::new_nonce().unwrap(),
        };
        let seen = Cell::new(false);
        let result = apply(
            dir,
            &request,
            1001,
            Some("low-power"),
            |_| {
                if seen.replace(true) {
                    Err(changed())
                } else {
                    Ok(old.clone())
                }
            },
            |_, _| panic!("must not write to an unverified controller"),
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
    })
}
