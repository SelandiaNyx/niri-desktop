//! Check public copy disclosure, disabled states and preview widgets
//! on the private GTK test thread. All pictures are synthetic RGB.

use super::*;
use crate::run_on_adw_test_thread;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::greeter_wallpaper::{Bitmap, Issue, Size, Status};

fn widgets() -> Widgets {
    Widgets {
        pane: gtk4::Box::new(gtk4::Orientation::Vertical, 4),
        sync: gtk4::Button::new(),
        pick: gtk4::Button::new(),
        undo: gtk4::Button::new(),
        refresh: gtk4::Button::new(),
        badge: gtk4::Label::new(None),
        status: gtk4::Label::new(None),
    }
}

#[test]
fn greeter_policy_copy_is_localized_and_specific() {
    for loc in UiLocale::ALL {
        for issue in [
            Issue::Source,
            Issue::Unsupported,
            Issue::Decoder,
            Issue::NoGreeter,
            Issue::NoHelper,
            Issue::Unmanaged,
            Issue::OtherImage,
            Issue::History,
            Issue::NoUndo,
            Issue::Unchanged,
            Issue::Changed,
            Issue::Cancelled,
            Issue::Denied,
            Issue::Unconfirmed,
        ] {
            let message = view::explanation(loc, issue);
            assert!(!message.is_empty());
            assert_eq!(
                validate_single_language_copy(loc, message),
                Ok(()),
                "{issue:?}"
            );
        }
    }
}

#[test]
fn greeter_policy_review_is_non_default_and_restricted_to_checked_actions() {
    run_on_adw_test_thread(|| {
        let image = Bitmap::from_pixels(Size::new(2, 1).unwrap(), &[10; 6], 3, 6).unwrap();
        for loc in UiLocale::ALL {
            let w = widgets();
            let open = w.projection(false, loc);
            let locked = w.projection(true, loc);
            let base = Status {
                greeter: true,
                helper: true,
                decoder: true,
                file: Ok(false),
            };
            open(base);
            assert!(w.sync.is_sensitive() && w.pick.is_sensitive() && !w.undo.is_visible());
            for status in [
                Status {
                    helper: false,
                    ..base
                },
                Status {
                    decoder: false,
                    ..base
                },
                Status {
                    greeter: false,
                    ..base
                },
                Status {
                    file: Err(Issue::OtherImage),
                    ..base
                },
                Status {
                    file: Err(Issue::Unmanaged),
                    ..base
                },
            ] {
                open(status);
                assert!(!w.sync.is_sensitive() && !w.pick.is_sensitive() && !w.undo.is_sensitive());
                assert_eq!(validate_single_language_copy(loc, &w.status.text()), Ok(()));
            }
            let stored = Status {
                file: Ok(true),
                ..base
            };
            for unavailable in [
                Status {
                    greeter: false,
                    ..stored
                },
                Status {
                    decoder: false,
                    ..stored
                },
            ] {
                open(unavailable);
                assert!(!w.sync.is_sensitive() && w.undo.is_visible() && w.undo.is_sensitive());
            }
            locked(stored);
            assert!(!w.sync.is_sensitive() && !w.pick.is_sensitive() && !w.undo.is_sensitive());
            assert!(w.refresh.is_sensitive());
            for (undo, before, after) in [
                (false, false, true),
                (false, true, true),
                (true, true, true),
                (true, true, false),
            ] {
                let d = view::dialog(
                    loc,
                    undo,
                    before.then(|| (&image).into()),
                    after.then(|| (&image).into()),
                );
                assert_eq!(d.default_response().as_deref(), Some("cancel"));
                assert_eq!(d.close_response().as_str(), "cancel");
                assert_eq!(validate_single_language_copy(loc, &d.body()), Ok(()));
                assert!(d.extra_child().is_some());
                if after {
                    assert!(d.body().contains(match loc {
                        UiLocale::ZhCn => "所有账户",
                        UiLocale::EnUs => "all local accounts",
                    }));
                }
            }
            let weak = w.pane.downgrade();
            drop(w);
            open(base);
            assert!(weak.upgrade().is_none());
            eprintln!("GREETER_REVIEW_GTK_COMPLETED {loc:?}");
        }
    });
}
