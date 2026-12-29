//! Exercise the actual configs-editor widgets and dialog actions without a
//! Studio runtime, host service or file access. Use the shared Adwaita test
//! thread. The completion marker distinguishes display runs from headless CI.

use super::editor_ui::build_widgets;
use super::file_loader::install_text;
use super::save_undo::review::review_dialog;
use super::session::{Controls, Phase};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_ipc::UiLocale;

fn read(buf: &gtk4::TextBuffer) -> String {
    buf.text(&buf.start_iter(), &buf.end_iter(), true).into()
}

fn widgets(label: &'static str, test: impl Fn(UiLocale) + Send + 'static) {
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            test(loc);
        }
        eprintln!("EDITOR_GTK_COMPLETED {label}");
    });
}

#[test]
fn availability_and_archive_access_are_independent_of_undo() {
    widgets("controls", |loc| {
        let (card, ui) = build_widgets(loc);
        let mut state = Controls::default();
        let primary = ui.save.upgrade().unwrap();
        let undo = ui.undo.upgrade().unwrap();
        let preview = ui.preview.upgrade().unwrap();
        let view = ui.view.upgrade().unwrap();
        ui.update_controls(state);
        assert!(!primary.is_sensitive() && !undo.is_sensitive() && !view.is_editable());
        state.loaded = true;
        state.archived = true;
        ui.update_controls(state);
        assert!(primary.is_sensitive() && preview.is_sensitive());
        assert!(view.is_editable() && !undo.is_sensitive());
        state.archived = false;
        state.inverse = true;
        ui.update_controls(state);
        assert!(!preview.is_sensitive() && undo.is_sensitive());
        state.dirty = true;
        ui.update_controls(state);
        assert!(primary.is_sensitive() && !undo.is_sensitive());
        state.conflict = true;
        ui.update_controls(state);
        assert!(view.is_editable() && !primary.is_sensitive() && !undo.is_sensitive());
        assert!(ui.reload.upgrade().unwrap().is_sensitive());
        state.conflict = false;
        for phase in [
            Phase::Opening,
            Phase::Inspecting,
            Phase::Confirming,
            Phase::Writing,
        ] {
            state.phase = phase;
            ui.update_controls(state);
            assert_eq!(view.is_editable(), phase == Phase::Inspecting);
            assert!(!primary.is_sensitive() && !undo.is_sensitive());
        }
        for (read_only, mode) in [(true, false), (false, true), (true, true)] {
            ui.update_controls(Controls {
                read_only,
                preview: mode,
                loaded: true,
                archived: true,
                inverse: true,
                ..Default::default()
            });
            assert!(preview.is_sensitive() && ui.diff.upgrade().unwrap().is_sensitive());
            assert!(!view.is_editable() && !primary.is_sensitive() && !undo.is_sensitive());
        }
        let minimum = card.measure(gtk4::Orientation::Horizontal, -1).0;
        assert!(minimum <= 728, "unexpected editor width {minimum}");
    });
}

#[test]
fn long_selected_target_and_archive_do_not_widen_the_card_or_retain_it() {
    widgets("layout", |loc| {
        let (card, ui) = build_widgets(loc);
        let path = format!("/config/{}/settings.conf", "directory".repeat(32));
        let title = if loc.is_zh() {
            "共享配置文件".repeat(24)
        } else {
            "custom-service-overlay".repeat(12)
        };
        ui.file_model.upgrade().unwrap().append(&title);
        ui.file.upgrade().unwrap().set_selected(0);
        ui.path.upgrade().unwrap().set_text(&path);
        ui.description.upgrade().unwrap().set_text(&path);
        ui.history.upgrade().unwrap().set_visible(true);
        ui.backups
            .upgrade()
            .unwrap()
            .set_model(Some(&gtk4::StringList::new(&[
                "Backup 32 · 2026-01-01 12:34 +00:00 · 524288 bytes",
            ])));
        ui.backups.upgrade().unwrap().set_selected(0);
        ui.update_controls(Controls {
            loaded: true,
            selectable: true,
            archived: true,
            inverse: true,
            ..Default::default()
        });
        let minimum = card.measure(gtk4::Orientation::Horizontal, -1).0;
        assert!(
            minimum <= 728,
            "long editor selection requested {minimum}px"
        );
        drop(card);
        assert!(ui.card.upgrade().is_none());
        // An unrooted GtkTextView can retain a toolkit reference even for an
        // empty buffer. It must no longer have a parent keeping the card alive.
        assert!(ui.description.upgrade().is_none());
        assert!(ui.view.upgrade().is_none_or(|view| view.parent().is_none()));
    });
}

#[test]
fn replacing_documents_clears_text_undo_without_overwriting_the_draft_on_preview() {
    widgets("buffer", |loc| {
        let (_card, ui) = build_widgets(loc);
        let view = ui.view.upgrade().unwrap();
        let buf = view.buffer();
        install_text(&buf, "FIRST=value\n");
        assert!(!buf.can_undo() && !buf.is_modified());
        buf.begin_user_action();
        buf.insert_at_cursor("# draft\n");
        buf.end_user_action();
        assert!(buf.can_undo() && buf.is_modified());
        let draft = read(&buf);
        ui.show_output(Some("HISTORICAL=copy\n"));
        let output = ui.output.upgrade().unwrap();
        assert_eq!(read(&output), "HISTORICAL=copy\n");
        assert_eq!(read(&buf), draft);
        let scroller = ui.output_scroll.upgrade().unwrap();
        assert!(scroller.is_visible());
        let editor = ui.editor_scroll.upgrade().unwrap();
        let header = ui.output_header.upgrade().unwrap();
        assert!(header.is_visible() && ui.close_output.upgrade().unwrap().is_visible());
        assert!(
            editor.min_content_height() + scroller.min_content_height()
                < super::editor_ui::EDITOR_HEIGHT
        );
        let preview = scroller
            .child()
            .unwrap()
            .downcast::<gtk4::TextView>()
            .unwrap();
        assert!(!preview.is_editable());
        ui.show_output(None);
        assert!(!scroller.is_visible() && read(&output).is_empty());
        assert!(!header.is_visible());
        assert_eq!(editor.min_content_height(), super::editor_ui::EDITOR_HEIGHT);
        assert_eq!(read(&buf), draft);
        install_text(&buf, "SECOND=loaded\n");
        assert!(!buf.is_modified() && !buf.can_undo());
        assert_eq!(read(&buf), "SECOND=loaded\n");
    });
}

#[test]
fn confirm_defaults_to_cancel_and_all_review_pages_are_read_only() {
    widgets("review", |loc| {
        let diff = format!("{}last change\n", "one line\n".repeat(4000));
        for undo in [false, true] {
            let dialog = review_dialog(
                "fixture",
                "review",
                "fixture environment.conf",
                &diff,
                undo,
                loc,
            );
            assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
            assert_eq!(dialog.close_response().as_str(), "cancel");
            assert_eq!(
                dialog.response_appearance("commit"),
                if undo {
                    libadwaita::ResponseAppearance::Destructive
                } else {
                    libadwaita::ResponseAppearance::Suggested
                }
            );
            let pane = dialog
                .extra_child()
                .unwrap()
                .downcast::<gtk4::Box>()
                .unwrap();
            let target = pane
                .first_child()
                .unwrap()
                .downcast::<gtk4::Label>()
                .unwrap();
            assert_eq!(target.text().as_str(), "fixture environment.conf");
            let scroll = target
                .next_sibling()
                .unwrap()
                .downcast::<gtk4::ScrolledWindow>()
                .unwrap();
            let view = scroll
                .child()
                .unwrap()
                .downcast::<gtk4::TextView>()
                .unwrap();
            assert!(!view.is_editable());
            let row = pane.last_child().unwrap();
            let prev = row
                .first_child()
                .unwrap()
                .downcast::<gtk4::Button>()
                .unwrap();
            let next = row
                .last_child()
                .unwrap()
                .downcast::<gtk4::Button>()
                .unwrap();
            let first = read(&view.buffer());
            assert!(!prev.is_sensitive() && next.is_sensitive());
            next.emit_clicked();
            assert!(prev.is_sensitive() && !next.is_sensitive());
            let last = read(&view.buffer());
            assert_eq!(format!("{first}{last}"), diff);
            prev.emit_clicked();
            assert_eq!(read(&view.buffer()), first);
        }
    });
}
