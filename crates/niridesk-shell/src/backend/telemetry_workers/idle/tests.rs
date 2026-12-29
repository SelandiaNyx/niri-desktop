//! Synthetic documents and handles only. No compositor or login bus.
use super::*;
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::{cell::Cell, fs};

#[test]
fn idle_policy_all_disabled_can_be_enabled_and_reuses_live_watcher() {
    let root = SocketWorkspace::new().unwrap();
    let file = root.join("power.json");
    let mut slot = None;
    let creates = Cell::new(0);
    let updates = Cell::new(0);
    let apply = |slot: &mut Option<Cell<IdlePowerSchedule>>| {
        reconcile(
            slot,
            load(&root),
            false,
            |watcher, value| {
                updates.set(updates.get() + 1);
                watcher.set(value);
                true
            },
            |value| {
                creates.set(creates.get() + 1);
                Some(Cell::new(value))
            },
        )
    };
    let off = r#"{"lock_minutes":0,"screen_minutes":0,"suspend_minutes":0}"#;
    fs::write(&file, off).unwrap();
    apply(&mut slot);
    assert!(slot.is_none());
    fs::write(&file, off.replace("lock_minutes\":0", "lock_minutes\":5")).unwrap();
    apply(&mut slot);
    assert_eq!(creates.get(), 1);
    let before = slot.as_ref().unwrap().get();
    assert_eq!(before.lock_timeout, Some(Duration::from_secs(300)));
    assert!(!before.lock_ignores_inhibitors);
    assert!(before.suspend_timeout.is_none());
    fs::write(&file, r#"{"lock_minutes":4294967295}"#).unwrap();
    apply(&mut slot);
    assert_eq!(slot.as_ref().unwrap().get(), before);
    assert_eq!(updates.get(), 0);
    fs::write(&file, off).unwrap();
    apply(&mut slot);
    assert!(slot.as_ref().unwrap().get().to_configs().is_empty());
    fs::write(&file, "{}").unwrap();
    apply(&mut slot);
    assert_eq!(
        slot.as_ref().unwrap().get(),
        schedule(MigratedPowerState::default())
    );
    assert_eq!(creates.get(), 1);
    assert_eq!(updates.get(), 2);
}

#[test]
fn idle_policy_startup_failure_preserves_lock_and_failed_retry_keeps_old_handle() {
    let broken = || Err(io::Error::from(io::ErrorKind::InvalidData));
    let mut slot = None;
    reconcile(&mut slot, broken(), true, |_, _| false, Some);
    let old = slot.unwrap();
    assert!(old.lock_timeout.is_some());
    assert!(old.suspend_timeout.is_none());
    assert!(old.dpms_off_timeout.is_none());
    reconcile(
        &mut slot,
        Ok(schedule(MigratedPowerState::default())),
        false,
        |_, _| false,
        |_| None,
    );
    assert_eq!(slot, Some(old));
    reconcile(
        &mut slot,
        broken(),
        false,
        |_, _| panic!("invalid reload"),
        |_| panic!("invalid startup"),
    );
    assert_eq!(slot, Some(old));
}

#[test]
fn awake_does_not_bypass_session_lock_or_suppress_resume() {
    use super::{IdleEvent, IdleStage, inhibited};
    use niridesk_ipc::SceneAwake::{Available, Manual, Scene};
    for owner in [Available, Manual, Scene] {
        assert!(!inhibited(owner, &IdleEvent::Idled(IdleStage::Lock)));
        assert!(!inhibited(owner, &IdleEvent::Resumed(IdleStage::DpmsOff)));
        for stage in [IdleStage::DpmsOff, IdleStage::Suspend] {
            assert_eq!(
                inhibited(owner, &IdleEvent::Idled(stage)),
                owner != Available
            );
        }
    }
}
