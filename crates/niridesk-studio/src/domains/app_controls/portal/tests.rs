//! Native, isolated GTK interactions with fictitious launcher entries.
//! Never dispatch an inspection from this suite. Service effects live in
//! the independent private-bus tests in niridesk-sys.

use super::*;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use niridesk_sys::apps_and_store::parse_desktop_entry_str;
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn app(id: &str) -> DesktopAppEntry {
    let file = format!("{id}.desktop");
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Image\nName[zh_CN]=图像\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 {id}\nX-Flatpak={id}\n"
    );
    parse_desktop_entry_str(&file, Path::new(&file), &entry).unwrap()
}

fn descendants<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut cursor = root.first_child();
    let mut found = Vec::new();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        if let Ok(result) = child.clone().downcast::<T>() {
            found.push(result);
        } else {
            found.extend(descendants(&child));
        }
    }
    found
}

fn until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < end);
        let _ = glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn fits(view: &impl IsA<gtk4::Widget>, max: i32) {
    let min = view.measure(gtk4::Orientation::Horizontal, -1).0;
    assert!(min <= max, "minimum width {min}");
}

#[test]
fn scope_race_consent_and_issues_are_single_language() {
    for loc in UiLocale::ALL {
        let check = |s| validate_single_language_copy(loc, s).unwrap();
        for text in [
            copy::scope(loc),
            copy::title(loc),
            copy::idle(loc),
            copy::risk(loc),
        ] {
            check(text);
        }
        for allow in [true, false] {
            check(copy::effect(loc, allow));
            check(copy::consent(loc, allow));
            check(copy::action(loc, allow));
        }
        for device in [Device::Camera, Device::Microphone] {
            check(copy::device(loc, device));
        }
        for pref in [
            Preference::Allow,
            Preference::Deny,
            Preference::Ask,
            Preference::Other,
            Preference::Missing,
        ] {
            check(copy::preference(loc, pref));
        }
        for issue in [
            Issue::Unsupported,
            Issue::Inventory,
            Issue::SharedId,
            Issue::Launcher,
            Issue::Session,
            Issue::Stopped,
            Issue::Protocol,
            Issue::Denied,
            Issue::Busy,
            Issue::Expired,
            Issue::Changed,
            Issue::Unavailable,
            Issue::Unverified,
        ] {
            check(copy::issue(loc, issue));
        }
    }
}

#[test]
fn passive_picker_never_selects_first_and_resets_on_republication() {
    crate::run_on_adw_test_thread(|| {
        let overlay = libadwaita::ToastOverlay::new();
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(overlay.clone(), host.clone(), StudioTab::AudioCapture);
        let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
        let window = libadwaita::Window::builder().default_width(650).build();
        window.present();
        for loc in UiLocale::ALL {
            let first = app("org.example.A");
            let mut second = app("org.example.B");
            second.name_en = format!("\u{202e}{}\n", "Long".repeat(100));
            let mut invalid = first.clone();
            invalid.exec_argv.clear();
            *runtime.applications.apps.borrow_mut() =
                vec![first.clone(), second.clone(), invalid.clone()];
            assert!(descendants::<gtk4::DropDown>(&chooser(&runtime, &coord, loc)).is_empty());
            assert!(descendants::<gtk4::Button>(&editor(&runtime, &coord, loc, &first)).is_empty());
            let mut regular = runtime.clone();
            regular.read_only_mode = false;
            assert!(
                descendants::<gtk4::Button>(&editor(&regular, &coord, loc, &invalid)).is_empty()
            );
            let direct = editor(&regular, &coord, loc, &first);
            let view = chooser(&regular, &coord, loc);
            let weak = view.downgrade();
            let root = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            root.append(&direct);
            root.append(&view);
            window.set_content(Some(&root));
            until(|| view.is_mapped());
            fits(&direct, 440);
            fits(&view, 728);
            let picker = descendants::<gtk4::DropDown>(&view).pop().unwrap();
            assert_eq!(picker.model().unwrap().n_items(), 3);
            assert_eq!(picker.selected(), 0);
            assert!(picker.has_css_class("nd-user-content"));
            let load = |box_: &gtk4::Box| {
                descendants::<gtk4::Button>(box_)
                    .into_iter()
                    .find(|button| {
                        button.label().as_deref()
                            == Some(tr(loc, "读取门户权限", "Check portal permissions"))
                    })
            };
            assert!(load(&view).is_none());
            picker.set_selected(1);
            let old = load(&view).unwrap();
            assert!(old.is_sensitive());
            assert!(
                descendants::<gtk4::Label>(&view)
                    .iter()
                    .any(|label| label.text() == copy::idle(loc))
            );
            let shared = runtime.applications.record(&first.desktop_id);
            assert!(shared.portal.begin());
            assert!(!shared.portal.begin());
            assert!(!old.is_sensitive() && !load(&direct).unwrap().is_sensitive());
            picker.set_selected(2);
            assert!(!old.is_mapped());
            assert!(load(&view).unwrap().is_sensitive());
            shared.portal.finish(Err(Issue::Unverified));
            assert!(load(&direct).unwrap().is_sensitive());
            fits(&view, 728);
            *runtime.applications.apps.borrow_mut() = vec![second];
            runtime.applications.catalog_changed.emit();
            assert!(load(&view).is_none());
            assert_eq!(descendants::<gtk4::DropDown>(&view)[0].selected(), 0);
            let replaced = load(&direct).unwrap();
            assert!(!replaced.is_sensitive());
            replaced.emit_clicked();
            assert!(
                descendants::<gtk4::Label>(&direct)
                    .into_iter()
                    .any(|label| label.text() == copy::issue(loc, Issue::Launcher))
            );
            runtime.applications.apps.borrow_mut().push(first);
            runtime.applications.catalog_changed.emit();
            assert!(load(&direct).unwrap().is_sensitive());
            runtime.applications.apps.borrow_mut().clear();
            runtime.applications.catalog_changed.emit();
            assert!(descendants::<gtk4::DropDown>(&view).is_empty());
            window.set_content(gtk4::Widget::NONE);
            drop(root);
            drop(view);
            until(|| weak.upgrade().is_none());
            eprintln!("PORTAL_PICKER_GTK_COMPLETED");
        }
        window.destroy();
    });
}

#[test]
fn only_explicit_rows_offer_a_change_and_denial_is_local() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for value in [
                Ok(Preference::Allow),
                Ok(Preference::Deny),
                Ok(Preference::Ask),
                Ok(Preference::Missing),
                Ok(Preference::Other),
                Err(Issue::Denied),
            ] {
                let list = build_list();
                let called = Rc::new(Cell::new(false));
                let marked = called.clone();
                actions::device_row(&list, loc, Device::Camera, value, move || marked.set(true));
                actions::device_row(&list, loc, Device::Microphone, Err(Issue::Denied), || {
                    panic!("unexpected")
                });
                let buttons = descendants::<gtk4::Button>(&list);
                if matches!(value, Ok(Preference::Allow | Preference::Deny)) {
                    assert_eq!(buttons.len(), 1);
                    assert_eq!(
                        buttons[0].label().as_deref(),
                        Some(copy::action(loc, value == Ok(Preference::Deny)))
                    );
                    buttons[0].emit_clicked();
                    assert!(called.get());
                } else {
                    assert!(buttons.is_empty());
                }
                fits(&list, 430);
            }
            eprintln!("PORTAL_ROWS_GTK_COMPLETED");
        }
    });
}

#[test]
fn cancel_default_grant_and_restore_both_require_consent_exactly_once() {
    crate::run_on_adw_test_thread(|| {
        let window = libadwaita::Window::builder()
            .default_width(600)
            .default_height(650)
            .build();
        let parent = gtk4::Button::new();
        window.set_content(Some(&parent));
        window.present();
        until(|| parent.is_mapped());
        for loc in UiLocale::ALL {
            let prompt = confirm::Prompt::default();
            for (device, allow, undo, save) in [
                (Device::Camera, true, false, true),
                (Device::Microphone, true, true, true),
                (Device::Camera, false, true, false),
                (Device::Microphone, false, false, true),
            ] {
                let id = format!("org.example.{}", "a".repeat(200));
                let (dialog, guard) = confirm::Details {
                    id: &id,
                    origin: "fixture · stable",
                    device,
                    allow,
                    undo,
                }
                .dialog(loc);
                let check = guard.upgrade().unwrap();
                let applied = Rc::new(Cell::new(0));
                let observed = applied.clone();
                prompt.bind(&dialog, guard, move || observed.set(observed.get() + 1));
                dialog.present(Some(&parent));
                until(|| dialog.is_mapped() && window.visible_dialog().is_some());
                assert!(!check.is_active());
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response(), "cancel");
                assert_eq!(dialog.body(), copy::effect(loc, allow));
                assert!(!dialog.is_response_enabled("save"));
                let labels = descendants::<gtk4::Label>(&dialog);
                assert!(
                    labels.iter().any(|label| label.text().as_str() == id
                        && label.has_css_class("nd-user-content"))
                );
                assert!(labels.iter().any(|label| label.text() == copy::risk(loc)));
                assert!(
                    labels
                        .iter()
                        .any(|label| label.text() == copy::consent(loc, allow))
                );
                assert!(labels.iter().any(|label| label.text() == copy::scope(loc)));
                fits(&dialog, 728);
                for yes in [true, false, true] {
                    check.set_active(yes);
                    assert_eq!(dialog.is_response_enabled("save"), yes);
                }
                let text = if save {
                    copy::action(loc, allow)
                } else {
                    tr(loc, "取消", "Cancel")
                };
                descendants::<gtk4::Button>(&dialog)
                    .into_iter()
                    .find(|button| button.label().as_deref() == Some(text))
                    .unwrap()
                    .emit_clicked();
                until(|| window.visible_dialog().is_none());
                dialog.emit_by_name::<()>("response", &[&"save"]);
                assert_eq!(applied.get(), usize::from(save));
            }
            let details = confirm::Details {
                id: "org.example.A",
                origin: "fixture",
                device: Device::Camera,
                allow: true,
                undo: true,
            };
            let (old, guard) = details.dialog(loc);
            guard.upgrade().unwrap().set_active(true);
            prompt.bind(&old, guard, || panic!("replaced"));
            let (current, guard) = details.dialog(loc);
            guard.upgrade().unwrap().set_active(true);
            prompt.bind(&current, guard, || panic!("withdrawn"));
            old.emit_by_name::<()>("response", &[&"save"]);
            prompt.withdraw();
            current.emit_by_name::<()>("response", &[&"save"]);
            let (unchecked, guard) = details.dialog(loc);
            prompt.bind(&unchecked, guard, || panic!("unchecked"));
            unchecked.emit_by_name::<()>("response", &[&"save"]);
            eprintln!("PORTAL_REVIEW_GTK_COMPLETED");
        }
        window.destroy();
    });
}
