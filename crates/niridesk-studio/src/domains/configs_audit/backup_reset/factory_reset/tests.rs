//! Pure and private-display tests for the factory gate and scope controls.
//! These checks never pass a real settings root to the backend.

use super::*;

#[test]
fn factory_review_unmapping_or_a_new_revision_revokes_queued_work() {
    let gate = Gate::default();
    let (first, cancelled) = gate.begin();
    assert!(gate.current(first));
    let (next, replacement) = gate.begin();
    assert!(!gate.current(first));
    assert!(cancelled.load(Ordering::Acquire));
    assert!(gate.current(next));
    drop(gate);
    assert!(replacement.load(Ordering::Acquire));
}

#[test]
fn factory_review_private_panel_is_bilingual_cancel_by_default_and_blocks_read_only() {
    use crate::run_on_adw_test_thread;
    use niridesk_design::validate_single_language_copy;
    use niridesk_sys::{FactoryItem, FactoryStatus};
    run_on_adw_test_thread(|| {
        for l in UiLocale::ALL {
            let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            let (checks, _, _, _) = controls(&panel, l);
            assert!(selected(&checks).is_empty());
            for (_, check) in &checks {
                check.upgrade().unwrap().set_active(true);
            }
            assert_eq!(selected(&checks), FactoryScope::ALL);
            let width = panel.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 640, "minimum width {width}");
            for status in [
                FactoryStatus::Change,
                FactoryStatus::Missing,
                FactoryStatus::Protected,
                FactoryStatus::Current,
                FactoryStatus::Superseded,
                FactoryStatus::NoUndo,
                FactoryStatus::Unverified,
            ] {
                assert!(validate_single_language_copy(l, copy::status(status, l)).is_ok());
                let items = [FactoryItem {
                    scope: FactoryScope::Appearance,
                    status,
                    diff: String::from("- font_size = 12\n+ font_size = 14\n"),
                }];
                for read_only in [true, false] {
                    for action in [FactoryAction::Reset, FactoryAction::Undo] {
                        let dialog = dialog::render(&items, action, true, read_only, l);
                        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                        assert_eq!(dialog.close_response().as_str(), "cancel");
                        assert_eq!(
                            dialog.has_response("apply"),
                            !read_only && status == FactoryStatus::Change
                        );
                        assert!(dialog.extra_child().is_some());
                        assert_eq!(validate_single_language_copy(l, &dialog.body()), Ok(()));
                        assert_eq!(
                            validate_single_language_copy(l, &copy::success(action, 2, l)),
                            Ok(())
                        );
                    }
                }
            }
            eprintln!("FACTORY_REVIEW_GTK_COMPLETED {l:?} min={width}");
        }
    });
}
