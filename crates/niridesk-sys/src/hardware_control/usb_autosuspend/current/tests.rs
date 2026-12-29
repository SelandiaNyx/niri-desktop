//! Request/receipt lifecycle with an in-memory USB snapshot. No hardware,
//! system bus, authentication, or privileged helper is contacted.

use super::*;
use crate::hardware_control::journal::Kind;
use crate::{hardware_control::usb_autosuspend::Field, system_ops::create_unique_stage_dir};
use std::{
    cell::RefCell,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

fn initial() -> Reading {
    Reading::from_identity(
        Key::new("1-2", Field::Control).unwrap(),
        "a".repeat(64),
        Value::Auto,
    )
    .unwrap()
}

#[tokio::test]
async fn save_and_undo_consume_only_the_bound_inverse() {
    let stage = create_unique_stage_dir("nd-usb-session").unwrap();
    let session = Session::at(stage.0.clone(), Kind::Usb).unwrap();
    let slot = RefCell::new(initial());
    let observe = |_: &Key| Ok(slot.borrow().clone());
    let apply = |request: Request, body: Option<Value>| {
        let before = slot.borrow().clone();
        let after = before.opposite();
        assert_eq!(request.key, *before.key());
        assert_eq!(request.base, before.version());
        assert_eq!(request.desired, after.version());
        assert_eq!(
            body,
            (request.operation == Operation::Save).then_some(after.value())
        );
        *slot.borrow_mut() = after;
        std::future::ready(Ok(request.desired))
    };
    let save = Action::load(initial(), session.clone()).unwrap();
    assert_eq!(save.submit(true, observe, apply).await, Err(Issue::NoUndo));
    save.submit(false, observe, apply).await.unwrap();
    let undo = Action::load(initial().opposite(), session.clone()).unwrap();
    assert!(undo.can_undo());
    let replacement =
        Reading::from_identity(initial().key().clone(), "b".repeat(64), Value::On).unwrap();
    assert!(
        !Action::load(replacement.clone(), session.clone())
            .unwrap()
            .can_undo()
    );
    assert_eq!(
        undo.submit(true, |_| Ok(replacement.clone()), apply).await,
        Err(Issue::Changed)
    );
    undo.submit(true, observe, apply).await.unwrap();
    assert_eq!(*slot.borrow(), initial());
    assert!(!Action::load(initial(), session).unwrap().can_undo());
    assert_eq!(undo.submit(true, observe, apply).await, Err(Issue::Changed));
}

#[tokio::test]
async fn missing_readback_or_wrong_receipt_never_succeeds() {
    for wrong in [false, true] {
        let stage = create_unique_stage_dir("nd-usb-proof").unwrap();
        let session = Session::at(stage.0.clone(), Kind::Usb).unwrap();
        let save = Action::load(initial(), session.clone()).unwrap();
        let result = save
            .submit(
                false,
                |_| Ok(initial()),
                |request, _| async move { Ok(if wrong { request.base } else { request.desired }) },
            )
            .await;
        assert_eq!(result, Err(Issue::Unconfirmed));
        assert!(
            !Action::load(initial().opposite(), session)
                .unwrap()
                .can_undo()
        );
    }
}

#[tokio::test]
async fn private_session_replacement_and_cancelled_authentication() {
    let stage = create_unique_stage_dir("nd-usb-actor").unwrap();
    let root = stage.0.join("actor");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Session::at(root.clone(), Kind::Usb).is_err());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let action = Action::load(initial(), Session::at(root.clone(), Kind::Usb).unwrap()).unwrap();
    let cancel = |_, _| std::future::ready(Err(authorization(PkexecError::Dismissed)));
    assert_eq!(
        action.submit(false, |_| Ok(initial()), cancel).await,
        Err(Issue::Cancelled)
    );
    let other = stage.0.join("elsewhere");
    fs::rename(&root, &other).unwrap();
    symlink(&other, &root).unwrap();
    assert_eq!(
        action.submit(false, |_| Ok(initial()), cancel).await,
        Err(Issue::NoSession)
    );
}
