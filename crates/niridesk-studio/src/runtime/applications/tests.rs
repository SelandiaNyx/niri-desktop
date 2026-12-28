//! Cross-page model tests. Simulate out-of-order reads, dismissed widgets,
//! and interleaved catalog scans without touching the session or GTK.

use super::*;
use niridesk_sys::{
    GpuLaunchMode,
    app_preferences::{
        AppPreference, PreferenceError, PreferenceKind as Kind, PreferenceState, UndoStatus,
    },
};

fn value(value: AppPreference) -> Result<PreferenceState, PreferenceError> {
    Ok(PreferenceState {
        value,
        history: UndoStatus::Undo,
        changed: true,
    })
}

#[test]
fn both_views_share_one_committed_record_and_drop_callbacks_with_rows() {
    let library = Seed::default().attach();
    let installed = library.record("a.desktop");
    let performance = library.record("a.desktop");
    assert!(Rc::ptr_eq(&installed, &performance));
    let events = Rc::new(RefCell::new(vec![]));
    let view: Rc<dyn Fn()> = {
        let events = events.clone();
        let row = installed.clone();
        Rc::new(move || events.borrow_mut().push((row.busy(), row.cpu())))
    };
    installed.changed.observe(&view);
    let transaction = performance.begin().unwrap();
    assert!(installed.busy() && installed.begin().is_none());
    assert!(!library.record("b.desktop").busy());
    assert!(!library.customized("a.desktop"));
    transaction.complete(Kind::Cpu, value(AppPreference::Cpu(vec![2, 5])));
    assert_eq!(&*events.borrow(), &[(true, vec![]), (false, vec![2, 5])]);
    assert_eq!(installed.history(Kind::Cpu), Some(Ok(UndoStatus::Undo)));
    assert!(library.customized("a.desktop"));
    drop(view);
    drop(performance.begin().unwrap());
    assert_eq!(events.borrow().len(), 2);
    assert!(!installed.busy());
}

#[test]
fn a_late_read_cannot_undo_a_save_or_a_fresher_inspection() {
    let row = Rc::new(AppRecord::default());
    let slow = row.reading().unwrap();
    let newer = row.reading().unwrap();
    row.apply_read(
        newer,
        [(Kind::Gpu, value(AppPreference::Gpu(GpuLaunchMode::Igpu)))],
    );
    row.apply_read(
        slow,
        [(Kind::Gpu, value(AppPreference::Gpu(GpuLaunchMode::Auto)))],
    );
    assert_eq!(row.gpu(), GpuLaunchMode::Igpu);
    let before = row.reading().unwrap();
    let writer = row.begin().unwrap();
    assert_eq!(row.reading(), None);
    writer.complete(Kind::Gpu, value(AppPreference::Gpu(GpuLaunchMode::Dgpu)));
    row.apply_read(
        before,
        [(Kind::Gpu, value(AppPreference::Gpu(GpuLaunchMode::Auto)))],
    );
    assert_eq!(row.gpu(), GpuLaunchMode::Dgpu);
}

#[test]
fn failed_record_isolated_and_cancelled_transaction_releases_window_state() {
    let row = Rc::new(AppRecord::default());
    row.begin()
        .unwrap()
        .complete(Kind::Cpu, value(AppPreference::Cpu(vec![3])));
    row.begin()
        .unwrap()
        .complete(Kind::Gpu, Err(PreferenceError::Malformed));
    assert_eq!(
        row.history(Kind::Gpu),
        Some(Err(PreferenceError::Malformed))
    );
    drop(row.begin().unwrap());
    assert_eq!(row.cpu(), vec![3]);
    assert!(!row.busy());
}

#[test]
fn installation_or_removal_supersedes_startup_and_earlier_scans() {
    let library = Seed::default().attach();
    let manual = library.start_scan();
    let uninstall = library.start_scan();
    assert!(library.publish(uninstall, vec![], DesktopAppIndex::default()));
    assert!(!library.publish(manual, vec![], DesktopAppIndex::default()));
    assert!(!library.publish(0, vec![], DesktopAppIndex::default()));
    assert!(!library.customized("unseen.desktop"));
    assert!(library.records.borrow().is_empty());
}

#[test]
fn observers_may_register_or_disappear_during_notification() {
    let changes = Rc::new(Changes::default());
    let hits = Rc::new(Cell::new(0));
    let extra: Rc<dyn Fn()> = {
        let hits = hits.clone();
        Rc::new(move || hits.set(hits.get() + 1))
    };
    let first: Rc<dyn Fn()> = {
        let changes = changes.clone();
        let extra = extra.clone();
        Rc::new(move || changes.observe(&extra))
    };
    changes.observe(&first);
    changes.emit();
    assert_eq!(hits.get(), 0);
    drop(first);
    changes.emit();
    assert_eq!(hits.get(), 1);
}
