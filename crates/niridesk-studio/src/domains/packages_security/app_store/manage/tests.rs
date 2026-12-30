//! Store chooser tests. Both locales use synthetic package metadata and
//! same-name launchers. No package manager, desktop index or app is invoked.

use std::time::{Duration, Instant};

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::chooser;

#[test]
fn a_cached_id_disagrees_on_target_or_command_but_names_do_not_define_identity() {
    let app = niridesk_sys::apps_and_store::parse_desktop_entry_str(
        "Editor.desktop",
        std::path::Path::new("/bundle/Editor.desktop"),
        "[Desktop Entry]\nType=Application\nName=Editor\nExec=demo --one\n",
    )
    .unwrap();
    use super::conflicts_with_catalog;
    assert!(!conflicts_with_catalog(&app, &[]));
    assert!(!conflicts_with_catalog(&app, std::slice::from_ref(&app)));
    let mut other = app.clone();
    other.desktop_path = "/personal/Editor.desktop".into();
    assert!(conflicts_with_catalog(&app, std::slice::from_ref(&other)));
    other.desktop_id = "editor.desktop".into();
    assert!(!conflicts_with_catalog(&app, std::slice::from_ref(&other)));
    let mut changed = app.clone();
    changed.exec_argv[1] = "--two".into();
    assert!(conflicts_with_catalog(&app, &[other, changed]));
}

fn descendants<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut found = Vec::new();
    let mut cursor = root.first_child();
    while let Some(item) = cursor {
        cursor = item.next_sibling();
        if let Ok(widget) = item.clone().downcast::<T>() {
            found.push(widget);
        } else {
            found.extend(descendants::<T>(&item));
        }
    }
    found
}

fn until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < end, "store dialog did not settle");
        let _ = gtk4::glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn verify(dialog: &libadwaita::AlertDialog, loc: UiLocale) {
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    assert_eq!(dialog.close_response(), "cancel");
    assert!(!dialog.is_heading_use_markup() && !dialog.is_body_use_markup());
    for text in [dialog.heading().unwrap(), dialog.body()] {
        assert_eq!(validate_single_language_copy(loc, &text), Ok(()));
    }
}

#[test]
fn identical_names_require_selection_by_id_and_keep_both_locales_narrow() {
    crate::run_on_adw_test_thread(|| {
        let window = libadwaita::Window::builder()
            .default_width(660)
            .default_height(580)
            .build();
        let parent = gtk4::Button::new();
        window.set_content(Some(&parent));
        window.present();
        until(|| parent.is_mapped());
        let id = format!("{}.desktop", "文档".repeat(38));
        for loc in UiLocale::ALL {
            for skipped in [false, true] {
                let entries = [
                    ("<b>Editor</b>", "A.desktop"),
                    ("<b>Editor</b>", id.as_str()),
                ];
                let (dialog, selected) = chooser::picker(loc, skipped, entries.into_iter());
                dialog.present(Some(&parent));
                until(|| dialog.is_mapped() && window.visible_dialog().is_some());
                verify(&dialog, loc);
                assert!(dialog.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
                let extra = dialog.extra_child().unwrap();
                let rows = descendants::<gtk4::CheckButton>(&extra);
                assert_eq!(rows.len(), 2);
                assert!(rows.iter().all(|row| !row.is_active()));
                assert_eq!(selected.get(), None);
                assert!(!dialog.is_response_enabled("manage"));
                for (index, row) in rows.iter().enumerate() {
                    let labels = descendants::<gtk4::Label>(row);
                    assert_eq!(labels[0].text(), entries[index].0);
                    assert_eq!(labels[1].text(), entries[index].1);
                    assert!(labels.iter().all(|l| l.has_css_class("nd-user-content")));
                    row.set_active(true);
                    assert!(dialog.is_response_enabled("manage"));
                    assert_eq!(selected.get(), Some(index));
                    assert_eq!(rows.iter().filter(|r| r.is_active()).count(), 1);
                }
                dialog.force_close();
                until(|| window.visible_dialog().is_none());
                eprintln!("STORE_PICKER_MAPPED {loc:?} skipped={skipped}");
            }
        }
        window.close();
    });
}

#[test]
fn no_launcher_and_unverified_launcher_have_distinct_package_only_views() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let mut previous = None;
            for skipped in [false, true] {
                let dialog = chooser::details(loc, skipped, "sample <1.0>");
                verify(&dialog, loc);
                assert_ne!(previous, Some(dialog.body()));
                previous = Some(dialog.body());
                assert!(!dialog.has_response("manage"));
                let label = dialog
                    .extra_child()
                    .unwrap()
                    .downcast::<gtk4::Label>()
                    .unwrap();
                assert!(label.has_css_class("nd-user-content"));
                assert_eq!(label.text(), "sample <1.0>");
            }
        }
    });
}
