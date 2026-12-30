//! Private GTK controls only. All filesystem fixtures are constructed on
//! the test worker before dispatch, never on GTK or in the user's profile.

use super::{card_build, copy, dialog};
use gtk4::prelude::*;
use libadwaita::{AlertDialog, prelude::*};
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KdlFileStatus::*, NiriSnapshotManager, fs_safe::sockets::SocketWorkspace};
use std::{fs, io::ErrorKind};

fn check(dialog: &AlertDialog, l: UiLocale, writable: bool) {
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    assert_eq!(dialog.close_response().as_str(), "cancel");
    assert_eq!(dialog.has_response("apply"), writable);
    for text in [dialog.heading().unwrap(), dialog.body()] {
        assert_eq!(validate_single_language_copy(l, &text), Ok(()), "{text}");
        assert!(!text.contains("secret-token"));
    }
    let child = dialog.extra_child().unwrap();
    let width = child.measure(gtk4::Orientation::Horizontal, -1).0;
    assert!(width <= 380, "review width {width}");
}

fn walk(widget: &gtk4::Widget, items: &mut Vec<gtk4::CheckButton>) {
    if let Some(check) = widget.downcast_ref::<gtk4::CheckButton>() {
        items.push(check.clone());
    }
    if let Some(label) = widget.downcast_ref::<gtk4::Label>() {
        assert!(!label.text().contains("secret-token"));
    }
    if let Some(text) = widget.downcast_ref::<gtk4::TextView>() {
        let buf = text.buffer();
        assert!(
            !buf.text(&buf.start_iter(), &buf.end_iter(), true)
                .contains("secret-token")
        );
    }
    let mut next = widget.first_child();
    while let Some(child) = next {
        next = child.next_sibling();
        walk(&child, items);
    }
}

#[test]
fn every_file_reason_and_recovery_message_is_single_language() {
    for l in UiLocale::ALL {
        for state in [
            Ready,
            Create,
            Remove,
            Unchanged,
            Inactive,
            Screen,
            Protected,
            Unverified,
            DifferentInstallation,
            Legacy,
            Superseded,
            Unconfirmed,
        ] {
            let reason = copy::status(l, state);
            assert_eq!(validate_single_language_copy(l, reason), Ok(()), "{reason}");
        }
        for kind in [
            ErrorKind::Interrupted,
            ErrorKind::AlreadyExists,
            ErrorKind::WouldBlock,
            ErrorKind::PermissionDenied,
            ErrorKind::FileTooLarge,
            ErrorKind::InvalidData,
            ErrorKind::NotFound,
            ErrorKind::Other,
        ] {
            let text = copy::error(l, kind);
            assert_eq!(validate_single_language_copy(l, text), Ok(()), "{text}");
        }
    }
}

#[test]
fn private_dialogs_require_selection_guard_sensitive_values_and_default_to_cancel() {
    let root = SocketWorkspace::new().unwrap();
    let profile = root.join("example");
    fs::create_dir(&profile).unwrap();
    let original = "environment { KEY \"secret-token\"; }\nlayout { gaps 9; }\n";
    let path = profile.join("config.kdl");
    fs::write(&path, original).unwrap();
    let manager = NiriSnapshotManager::new(&profile, root.join("state/backups"));
    let draft = manager.prepare_backup().unwrap();
    let row = draft.save("Local").unwrap();
    fs::write(&path, original.replace('9', "12")).unwrap();
    let review = row.review().unwrap();
    assert_eq!(review.files()[0].status(), Ready);
    row.toggle_deleted().unwrap();
    let removed = manager.backups().unwrap().entries.remove(0);
    crate::run_on_adw_test_thread(move || {
        for l in UiLocale::ALL {
            let mut width = 0;
            for readonly in [false, true] {
                let (row, entry, create, refresh) = card_build::controls(l, readonly);
                assert_eq!(entry.is_sensitive(), !readonly);
                assert_eq!(create.is_sensitive(), !readonly);
                assert!(refresh.is_sensitive());
                width = width.max(row.measure(gtk4::Orientation::Horizontal, -1).0);
                assert!(width <= 550, "toolbar width {width}");
                for dirty in [false, true] {
                    let (dialog, ids) = dialog::select(&review, readonly, dirty, l);
                    let writable = !readonly && !dirty;
                    check(&dialog, l, writable);
                    let mut checks = Vec::new();
                    walk(&dialog.extra_child().unwrap(), &mut checks);
                    assert!(ids.borrow().is_empty());
                    assert_eq!(checks.len(), usize::from(writable));
                    if writable {
                        assert!(!dialog.is_response_enabled("apply"));
                        checks[0].set_active(true);
                        assert_eq!(ids.borrow().iter().copied().collect::<Vec<_>>(), [0]);
                        assert!(dialog.is_response_enabled("apply"));
                        checks[0].set_active(false);
                        assert!(!dialog.is_response_enabled("apply"));
                    }
                }
            }
            for dialog in [
                dialog::create(&draft, "Example", l),
                dialog::restore(&review, &[0], false, l).unwrap(),
                dialog::restore(&review, &[0], true, l).unwrap(),
                dialog::archive(&row, false, l),
                dialog::archive(&removed, false, l),
                dialog::archive(&removed, true, l),
            ] {
                check(&dialog, l, true);
                walk(&dialog.extra_child().unwrap(), &mut Vec::new());
            }
            assert!(dialog::restore(&review, &[], false, l).is_none());
            assert!(dialog::restore(&review, &[1], false, l).is_none());
            let (restricted, _) =
                dialog::choices([("monitor.kdl", Screen, "")].into_iter(), false, false, l);
            check(&restricted, l, false);
            eprintln!("KDL_PRIVATE_DIALOG_OK {l:?} toolbar={width}");
        }
    });
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        original.replace('9', "12")
    );
}
