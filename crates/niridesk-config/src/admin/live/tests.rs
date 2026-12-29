//! Exercise the administrator transaction with private receipts and an
//! in-memory kernel. No test opens a real procfs/sysfs attribute for writing.

use super::*;
use crate::tests::{ACTOR, Test};
use niridesk_config::{
    memory::{Edit, Field::*},
    proof,
};
use std::cell::{Cell, RefCell};

const VM: Group = Group::VirtualMemory;
struct Mock {
    image: RefCell<Image>,
    writes: RefCell<Vec<Field>>,
    fail: Cell<Option<Field>>,
    drift: Cell<Option<(Field, Field, &'static str)>>,
}

impl Default for Mock {
    fn default() -> Self {
        let image = Image::capture(VM, |f| {
            Reading::parse(
                f,
                (4, 10 + f as u64),
                match f {
                    Swappiness => "100\n",
                    MapCount => "65535\n",
                    CachePressure => "50\n",
                    _ => unreachable!(),
                },
                (f == CachePressure).then_some(100),
            )
        });
        Self {
            image: RefCell::new(image),
            writes: RefCell::default(),
            fail: Cell::new(None),
            drift: Cell::new(None),
        }
    }
}

impl Knobs for Mock {
    fn read(&self, field: Field) -> io::Result<Reading> {
        self.image.borrow().get(field).cloned().ok_or_else(invalid)
    }
    fn change(&self, before: &Reading, after: &Reading) -> io::Result<()> {
        let field = before.field();
        if self.read(field)? != *before {
            return Err(conflict());
        }
        if self.fail.get() == Some(field) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.image.borrow_mut().replace(field, after.value())?;
        self.writes.borrow_mut().push(field);
        if let Some((trigger, which, value)) = self.drift.get()
            && trigger == field
        {
            self.image.borrow_mut().replace(which, value)?;
            self.drift.set(None);
        }
        Ok(())
    }
}

fn proposal(knobs: &Mock) -> (LiveRequest, Image) {
    let before = knobs.snapshot(VM);
    let edit = Edit::new(
        VM,
        [
            (MapCount, "1048576"),
            (Swappiness, "60"),
            (CachePressure, "100"),
        ],
    )
    .unwrap();
    let image = before.edited(&edit).unwrap();
    (
        LiveRequest {
            group: VM,
            operation: Operation::Save,
            base: before.version().unwrap(),
            desired: image.version().unwrap(),
            nonce: proof::new_nonce().unwrap(),
        },
        image,
    )
}

#[test]
fn verified_single_use_inverse_bound_to_same_actor() {
    let fixture = Test::new();
    let state = &fixture.install.state;
    let knobs = Mock::default();
    let old = knobs.snapshot(VM);
    let (req, image) = proposal(&knobs);
    let body = Some(image.encode().unwrap());
    assert_eq!(
        apply(&knobs, state, &req, ACTOR, body.clone()).unwrap(),
        req.desired
    );
    assert_eq!(knobs.snapshot(VM), image);
    assert_eq!(
        apply(&knobs, state, &req, ACTOR, body).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    let undo = LiveRequest {
        operation: Operation::Undo,
        base: req.desired,
        desired: req.base,
        ..req
    };
    assert!(apply(&knobs, state, &undo, ACTOR + 1, None).is_err());
    let mut wrong = undo.clone();
    wrong.nonce = proof::new_nonce().unwrap();
    assert!(apply(&knobs, state, &wrong, ACTOR, None).is_err());
    assert!(apply(&knobs, state, &undo, ACTOR, Some(String::new())).is_err());
    assert_eq!(knobs.snapshot(VM), image);
    assert_eq!(
        apply(&knobs, state, &undo, ACTOR, None).unwrap(),
        undo.desired
    );
    assert_eq!(knobs.snapshot(VM), old);
    *knobs.image.borrow_mut() = image;
    assert!(apply(&knobs, state, &undo, ACTOR, None).is_err());
}

#[test]
fn refusal_before_write_on_stale_body_or_failed_private_backup() {
    let fixture = Test::new();
    let state = &fixture.install.state;
    let knobs = Mock::default();
    let (req, image) = proposal(&knobs);
    let text = image.encode().unwrap();
    for body in [
        None,
        Some(format!("{text}\n")),
        Some(text.replace("1048576", "1048575")),
    ] {
        assert!(apply(&knobs, state, &req, ACTOR, body).is_err());
    }
    std::fs::create_dir(fixture.path.join("history/prepared.json")).unwrap();
    assert!(apply(&knobs, state, &req, ACTOR, Some(text)).is_err());
    assert!(knobs.writes.borrow().is_empty());
}

#[test]
fn partial_policy_failure_compensates_only_the_written_nodes_in_reverse() {
    let fixture = Test::new();
    let knobs = Mock::default();
    let (req, image) = proposal(&knobs);
    knobs.fail.set(Some(CachePressure));
    let state = &fixture.install.state;
    assert!(apply(&knobs, state, &req, ACTOR, Some(image.encode().unwrap())).is_err());
    assert_eq!(knobs.snapshot(VM).version().unwrap(), req.base);
    assert_eq!(
        &*knobs.writes.borrow(),
        &[Swappiness, MapCount, MapCount, Swappiness]
    );
}

#[test]
fn independent_writer_always_wins_and_is_never_reverted() {
    for changed in [Swappiness, CachePressure] {
        let fixture = Test::new();
        let knobs = Mock::default();
        let (req, image) = proposal(&knobs);
        knobs.drift.set(Some((MapCount, changed, "111")));
        let result = apply(
            &knobs,
            &fixture.install.state,
            &req,
            ACTOR,
            Some(image.encode().unwrap()),
        );
        assert!(result.is_err());
        assert_eq!(knobs.read(changed).unwrap().value(), "111");
        assert_eq!(knobs.read(MapCount).unwrap().value(), "65535");
        assert!(!knobs.writes.borrow().contains(&CachePressure));
        if changed == CachePressure {
            assert_eq!(knobs.read(Swappiness).unwrap().value(), "100");
        }
    }
}

#[test]
fn receipt_failure_compensates_successfully_written_state() {
    let knobs = Mock::default();
    let before = knobs.snapshot(VM);
    let (_, after) = proposal(&knobs);
    assert!(
        commit(
            &knobs,
            &before,
            &after,
            &before.changed_fields(&after).unwrap(),
            || Err(invalid())
        )
        .is_err()
    );
    assert_eq!(knobs.snapshot(VM), before);
}

#[test]
fn only_the_selected_field_changes() {
    let knobs = Mock::default();
    let before = knobs.snapshot(VM);
    let after = before
        .edited(&Edit::new(VM, [(MapCount, "98765")]).unwrap())
        .unwrap();
    commit(
        &knobs,
        &before,
        &after,
        &before.changed_fields(&after).unwrap(),
        || Ok(()),
    )
    .unwrap();
    assert_eq!(&*knobs.writes.borrow(), &[MapCount]);
}
