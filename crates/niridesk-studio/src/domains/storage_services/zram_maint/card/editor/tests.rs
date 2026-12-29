//! Test the edit state without reading /etc, invoking generators or requesting authorization.

use super::*;

#[test]
fn changing_one_field_preserves_inheritance_and_non_preset_size() {
    let mut draft = Draft {
        original_size: Some("min(ram/2,16384)".into()),
        ..Draft::default()
    };
    draft.choose_algorithm("lz4");
    assert!(draft.dirty());
    assert_eq!(draft.size, None);
    assert_eq!(draft.current_size(), Some("min(ram/2,16384)"));
    draft.reset();
    assert_eq!(draft.current_algorithm(), None);
    draft.choose_size("ram / 0");
    assert!(!draft.valid());
    draft.choose_size("min(ram/2,16384)");
    assert!(!draft.dirty());
    draft.original_size = Some("ram/2".to_owned());
    draft.choose_size("ram / 2");
    assert!(!draft.dirty());
    draft.choose_size("");
    assert!(!draft.valid());
    draft.reset();
    assert!(draft.valid());
}

#[test]
fn feedback_is_localized_and_contains_no_raw_error() {
    for loc in UiLocale::ALL {
        for error in [
            ZramError::Unreadable,
            ZramError::Unsupported,
            ZramError::InvalidSize,
            ZramError::InvalidAlgorithm,
            ZramError::NoChange,
            ZramError::NoUndo,
            ZramError::ReadOnly,
        ] {
            let text = review::error_text(loc, error);
            assert_eq!(
                niridesk_design::validate_single_language_copy(loc, text),
                Ok(()),
                "{text}"
            );
        }
    }
}

#[test]
fn preview_layout_preserves_inherited_values_and_releases_all_controls() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            niridesk_ipc::StudioTab::StorageServices,
        );
        let (rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let widgets = super::super::controls::build_configurator_pane(&rt, loc);
            let state = Editor::bind(&widgets, &rt, &coord, loc);
            state.refresh();
            assert_eq!(state.epoch.get(), 0);
            assert!(!widgets.apply_zram_btn.is_sensitive());
            assert!(!widgets.undo.is_sensitive());
            assert!(!widgets.size.is_sensitive());
            assert!(
                widgets
                    .size_buttons
                    .iter()
                    .all(|(_, b)| !b.has_css_class("active") && !b.is_sensitive())
            );
            assert!(
                widgets
                    .algo_buttons
                    .iter()
                    .all(|(_, b)| !b.has_css_class("active") && !b.is_sensitive())
            );
            state.draft.borrow_mut().original_size = Some("min(ram/2,16384)".to_owned());
            state.sync(true);
            assert_eq!(widgets.size.text(), "min(ram/2,16384)");
            assert!(
                widgets
                    .size_buttons
                    .iter()
                    .all(|(_, b)| !b.has_css_class("active"))
            );
            widgets.size_buttons[0].1.emit_clicked();
            assert!(!state.draft.borrow().dirty());
            for (_, b) in &widgets.algo_buttons {
                b.emit_clicked();
            }
            assert!(!state.draft.borrow().dirty());
            state.loaded(Err(ZramError::Unsupported));
            assert!(widgets.message.has_css_class("error"));
            let width = widgets.pane.measure(gtk4::Orientation::Horizontal, -1).0;
            let review = review::diff_view(loc, &"x".repeat(65536));
            let diff = review.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("ZRAM {loc:?} controls {width}px, review {diff}px");
            assert!(width <= 728);
            assert!(diff <= 410);
            let weak = Rc::downgrade(&state);
            drop(state);
            drop(widgets);
            assert!(weak.upgrade().is_none());
        }
    });
}
