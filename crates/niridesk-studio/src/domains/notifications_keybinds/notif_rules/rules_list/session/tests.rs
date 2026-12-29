//! Exercise the actual edit jobs against an in-memory database and real
//! GTK controls against an offscreen display. No daemon connection, OS
//! database, application startup, host configuration or subprocess.

use super::super::row_actions::move_rule_up_by_id;
use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::system_ops::notification_rules::build_silence_app_rule;
use std::rc::Rc;

#[test]
fn reviewed_changes_order_toggle_delete_undo_and_reject_stale_edits() {
    let mut store = StateStore::open_in_memory().unwrap();
    let empty = Snapshot::open(&store, None).unwrap();
    let a = build_silence_app_rule("chat").unwrap();
    let b = build_silence_app_rule("mail").unwrap();
    // Save/Undo jobs only use their own reviewed source. Never read this fallback.
    let unused = std::path::Path::new("");
    let inserted = Job::Save(empty.clone(), Edit::Add(Box::new(a.clone())))
        .apply(&mut store, unused)
        .unwrap();
    let two = Job::Save(inserted, Edit::Add(Box::new(b.clone())))
        .apply(&mut store, unused)
        .unwrap();
    let moved = Job::Save(two, Edit::Move(b.id.clone(), move_rule_up_by_id))
        .apply(&mut store, unused)
        .unwrap();
    assert_eq!(moved.rules(), &[b.clone(), a.clone()]);
    let off = Job::Save(moved, Edit::Toggle(b.id.clone(), false))
        .apply(&mut store, unused)
        .unwrap();
    assert!(!off.rules()[0].enabled);
    let deleted = Job::Save(off, Edit::Delete(a.id.clone()))
        .apply(&mut store, unused)
        .unwrap();
    assert_eq!(deleted.rules().len(), 1);
    let restored = Job::Undo(deleted).apply(&mut store, unused).unwrap();
    assert_eq!(restored.rules().len(), 2);
    assert_eq!(restored.rules()[1], a);
    assert!(restored.undo_rules().is_none());
    let stale = Job::Save(empty, Edit::Add(Box::new(a))).apply(&mut store, unused);
    assert_eq!(stale.err().map(Failure::classify), Some(Failure::Changed));
}

#[test]
fn feedback_is_bilingual_bounded_and_never_echoes_a_database_error() {
    let mut rule = build_silence_app_rule("test").unwrap();
    rule.name = format!("\u{202e}{}\n", "A".repeat(500));
    for loc in UiLocale::ALL {
        let body = undo_summary(loc, std::slice::from_ref(&rule), &[]);
        assert!(body.chars().count() < 220);
        assert!(!body.contains('\u{202e}'));
        for failure in [Failure::Changed, Failure::Invalid, Failure::Unavailable] {
            assert_eq!(
                validate_single_language_copy(loc, failure.text(loc)),
                Ok(())
            );
        }
        let error = SystemOpsError::CommandFailed("private diagnostic".into());
        assert!(
            !Failure::classify(error)
                .text(loc)
                .contains("private diagnostic")
        );
    }
}

#[test]
fn review_controls_are_bounded_and_never_sensitive_in_preview_or_conflict() {
    // SQLite work must finish before the shared GTK test thread runs.
    let mut db = StateStore::open_in_memory().unwrap();
    let empty = Snapshot::open(&db, None).unwrap();
    let saved = empty
        .save(&mut db, &[build_silence_app_rule("example").unwrap()])
        .unwrap();
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            let list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            let form = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            let status = gtk4::Label::new(None);
            body.append(&form);
            body.append(&status);
            body.append(&list);
            let validate: Rc<dyn Fn()> = Rc::new(|| {});
            let session = Session::new(
                &NotifRulesUi {
                    rules_card: &body,
                    ro_tip: "",
                    preview: &[],
                    form: &form,
                    body: &body,
                    rules_busy: &Rc::new(Cell::new(false)),
                    name_entry: &gtk4::Entry::new(),
                    app_entry: &gtk4::Entry::new(),
                    summary_entry: &gtk4::Entry::new(),
                    action_dd: &gtk4::DropDown::from_strings(&[]),
                    btn_add_rule: &gtk4::Button::new(),
                    rules_status_lbl: &status,
                    rules_list_box: &list,
                    validate_inputs: &validate,
                },
                loc,
            );
            let undo = session.undo.upgrade().unwrap();
            let reload = session.reload.upgrade().unwrap();
            session.availability(true, false, false);
            assert!(!undo.is_sensitive());
            *session.source.borrow_mut() = Some(saved.clone());
            session.availability(true, false, false);
            assert!(undo.is_sensitive() && reload.is_sensitive() && form.is_sensitive());
            for (ro, busy) in [(true, false), (false, true), (false, false)] {
                session.availability(false, ro, busy);
                assert!(!undo.is_sensitive() && !form.is_sensitive());
                assert_eq!(reload.is_sensitive(), !ro && !busy);
            }
            session.page.set(100);
            assert_eq!(session.page_range(50), 48..50);
            assert_eq!(session.page_range(24), 0..24);
            session.show(Failure::Changed.text(loc), true);
            assert!(body.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            drop((undo, reload, body));
            assert!(session.undo.upgrade().is_none() && session.message.upgrade().is_none());
        }
        eprintln!("RULES_GTK_COMPLETED");
    });
}
