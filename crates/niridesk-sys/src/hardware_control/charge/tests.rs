//! Pure old-rule parsing and scoped user receipts under a private runtime
//! root. No access to an installed helper, system settings or batteries.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use niridesk_config::{
    charge::{Key, Reading},
    proof::Operation,
};
use std::{cell::RefCell, future::ready};

fn old() -> Reading {
    Reading::from_identity(Key::new("BAT2").unwrap(), "a".repeat(64), Some(49), 75).unwrap()
}

#[test]
fn old_boot_files_require_exact_statements() {
    let line = "w- /sys/class/power_supply/BAT2/charge_control_end_threshold - - - - 80";
    assert_eq!(legacy::parse(&format!("   # {line}\n")), Legacy::None);
    for data in [
        line.to_string(),
        line.replace("charge_control_end", "charge_stop"),
    ] {
        assert_eq!(
            legacy::parse(&format!("# generated\n{data}\n")),
            Legacy::Rule {
                name: "BAT2".into(),
                end: 80
            }
        );
    }
    for invalid in [
        line.replace("BAT2", "../BAT2"),
        line.replace("BAT2", "BAT*"),
        line.replace("80", "80%"),
        line.replace("80", "40"),
        line.replace("w-", "w"),
        format!("{line}\n{line}"),
        format!("{line} # custom"),
    ] {
        assert_eq!(legacy::parse(&invalid), Legacy::Unknown);
    }
}

#[tokio::test]
async fn restore_only_the_current_battery_and_nonpreset_limit() {
    let root = create_unique_stage_dir("nd-charge-journal").unwrap();
    let session = Session::at(root.0.clone(), Kind::Charge).unwrap();
    let cell = RefCell::new(old());
    let read = |_: &Key| Ok(cell.borrow().clone());
    let action = Action::load(old(), session.clone()).unwrap();
    assert_eq!(action.proposed(Selection::Preset(75)), None);
    assert_eq!(action.proposed(Selection::Undo), None);
    action
        .submit(Selection::Preset(80), read, |req, body| {
            assert_eq!(body, Some(80));
            assert_eq!(req.operation, Operation::Save);
            let updated = old().change(80, Operation::Save).unwrap();
            assert_eq!(req.desired, updated.version());
            cell.replace(updated);
            ready(Ok(req.desired))
        })
        .await
        .unwrap();
    let changed = cell.borrow().clone();
    let restored = Action::load(changed.clone(), session.clone()).unwrap();
    assert_eq!(restored.proposed(Selection::Undo), Some(75));
    let replacement =
        Reading::from_identity(changed.key().clone(), "b".repeat(64), Some(49), 80).unwrap();
    assert_eq!(
        Action::load(replacement.clone(), session.clone())
            .unwrap()
            .proposed(Selection::Undo),
        None
    );
    let blocked = restored
        .submit(
            Selection::Undo,
            |_| Ok(replacement.clone()),
            |_, _| ready(Err(Issue::Denied)),
        )
        .await;
    assert_eq!(blocked, Err(Issue::Changed));
    restored
        .submit(Selection::Undo, read, |req, body| {
            assert_eq!(body, None);
            assert_eq!(req.operation, Operation::Undo);
            cell.replace(old());
            ready(Ok(req.desired))
        })
        .await
        .unwrap();
    assert_eq!(
        Action::load(old(), session)
            .unwrap()
            .proposed(Selection::Undo),
        None
    );
}

#[tokio::test]
async fn wrong_readback_does_not_publish_undo() {
    let root = create_unique_stage_dir("nd-charge-readback").unwrap();
    let session = Session::at(root.0.clone(), Kind::Charge).unwrap();
    let action = Action::load(old(), session.clone()).unwrap();
    let stale = action
        .submit(
            Selection::Preset(80),
            |_| Ok(old()),
            |req, _| ready(Ok(req.desired)),
        )
        .await;
    assert_eq!(stale, Err(Issue::Unconfirmed));
    let next = old().change(80, Operation::Save).unwrap();
    assert_eq!(
        Action::load(next, session)
            .unwrap()
            .proposed(Selection::Undo),
        None
    );
}
