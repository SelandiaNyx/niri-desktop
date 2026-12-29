//! Private journals and an in-memory device slot cover authorization,
//! replacement, rollback and cross-actor replay. No real hardware access.

use super::*;
use niridesk_config::{
    proof,
    usb::{Field, Value},
};
use std::io::ErrorKind;
use std::{
    cell::{Cell, RefCell},
    fs,
    os::unix::fs::DirBuilderExt,
};

struct Fake {
    state: RefCell<Reading>,
    writes: Cell<u32>,
    next_read_fails: Cell<bool>,
    disconnect_after_write: Cell<bool>,
}

impl Fake {
    fn new(field: Field) -> Self {
        let key = Key::new("2-3.1", field).unwrap();
        let val = if field == Field::Wakeup {
            Value::Enabled
        } else {
            Value::Auto
        };
        Self {
            state: RefCell::new(Reading::from_identity(key, "a".repeat(64), val).unwrap()),
            writes: Cell::new(0),
            next_read_fails: Cell::new(false),
            disconnect_after_write: Cell::new(false),
        }
    }
    fn current(&self) -> Reading {
        self.state.borrow().clone()
    }
    fn replace(&self) {
        let now = self.current();
        self.state.replace(
            Reading::from_identity(now.key().clone(), "b".repeat(64), now.value()).unwrap(),
        );
    }
    fn request(&self) -> Request {
        let old = self.current();
        Request {
            key: old.key().clone(),
            operation: Operation::Save,
            base: old.version(),
            desired: old.opposite().version(),
            nonce: proof::new_nonce().unwrap(),
        }
    }
}

impl Access for Fake {
    fn observe(&self, key: &Key) -> io::Result<Reading> {
        if self.next_read_fails.replace(false) {
            return Err(changed());
        }
        let actual = self.current();
        if key != actual.key() {
            return Err(denied());
        }
        Ok(actual)
    }
    fn change(&self, old: &Reading, next: &Reading) -> io::Result<()> {
        if self.current() != *old || old.opposite() != *next {
            return Err(changed());
        }
        self.state.replace(next.clone());
        self.writes.set(self.writes.get() + 1);
        if self.disconnect_after_write.get() {
            self.replace();
        }
        Ok(())
    }
}

fn denied() -> io::Error {
    ErrorKind::PermissionDenied.into()
}

fn private(f: impl FnOnce(&Directory)) {
    let path = std::env::temp_dir().join(proof::new_nonce().unwrap());
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let dir = Directory::open(&path, niridesk_fs::effective_uid()).unwrap();
    f(&dir);
    fs::remove_dir_all(path).unwrap();
}

#[test]
fn actual_settings_only_exact_save_then_bound_single_use_undo() {
    for field in [Field::Control, Field::Wakeup] {
        private(|dir| {
            let dev = Fake::new(field);
            let before = dev.current();
            let req = dev.request();
            let desired = before.opposite();
            let value = desired.value().text();
            for body in [
                None,
                Some(""),
                Some("AUTO"),
                Some("-1"),
                Some("on\n"),
                Some(before.value().text()),
            ] {
                assert!(apply(&dev, dir, &req, 1001, body).is_err());
            }
            let mut stale = req.clone();
            stale.desired = "d".repeat(64);
            assert!(apply(&dev, dir, &stale, 1001, Some(value)).is_err());
            assert_eq!(dev.writes.get(), 0);
            assert_eq!(
                apply(&dev, dir, &req, 1001, Some(value)).unwrap(),
                req.desired
            );
            assert_eq!(dev.current(), desired);
            assert!(apply(&dev, dir, &req, 1001, Some(value)).is_err());
            let mut undo = dev.request();
            undo.operation = Operation::Undo;
            assert!(apply(&dev, dir, &undo, 1001, None).is_err());
            undo.nonce = req.nonce;
            assert!(apply(&dev, dir, &undo, 1002, None).is_err());
            assert!(apply(&dev, dir, &undo, 1001, Some(before.value().text())).is_err());
            assert_eq!(dev.writes.get(), 1);
            assert_eq!(apply(&dev, dir, &undo, 1001, None).unwrap(), req.base);
            assert_eq!(dev.current(), before);
            assert!(apply(&dev, dir, &undo, 1001, None).is_err());
            assert_eq!(dev.writes.get(), 2);
        });
    }
}

#[test]
fn no_retry_or_rollback_on_a_reused_address() {
    private(|dir| {
        let dev = Fake::new(Field::Wakeup);
        let req = dev.request();
        dev.replace();
        assert!(apply(&dev, dir, &req, 1001, Some("disabled")).is_err());
        assert_eq!(dev.writes.get(), 0);
        let dev = Fake::new(Field::Wakeup);
        dev.disconnect_after_write.set(true);
        assert_eq!(
            apply(&dev, dir, &req, 1001, Some("disabled"))
                .unwrap_err()
                .kind(),
            ErrorKind::Other
        );
        assert_eq!(dev.writes.get(), 1);
    });
}

#[test]
fn failed_receipt_rolls_back_only_the_same_instance() {
    for unplug in [false, true] {
        let dev = Fake::new(Field::Control);
        let old = dev.current();
        let next = old.opposite();
        let err = commit(&dev, &old, &next, || {
            if unplug {
                dev.replace()
            }
            Err(denied())
        })
        .unwrap_err();
        if unplug {
            assert_eq!(err.kind(), ErrorKind::Other);
            assert_eq!(dev.writes.get(), 1);
        } else {
            assert_eq!(err.kind(), ErrorKind::PermissionDenied);
            assert_eq!(dev.writes.get(), 2);
            assert_eq!(dev.current(), old);
        }
    }
}
