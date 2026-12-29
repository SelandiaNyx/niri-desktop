//! Copy checks use both locales and every optional resource outcome.
//! Widget tests must use synthetic XDG roots and no system activation.
use super::*;
use niridesk_design::validate_single_language_copy;

#[test]
fn regional_labels_do_not_mix_languages() {
    for (loc, design) in [
        (UiLocale::ZhCn, niridesk_design::UiLocale::ZhCn),
        (UiLocale::EnUs, niridesk_design::UiLocale::EnUs),
    ] {
        let check = |s: &str| {
            assert!(validate_single_language_copy(design, s).is_ok(), "{s}");
        };
        for key in Field::ALL {
            check(copy::title(loc, key));
            check(copy::hint(loc, key));
        }
        for issue in [
            Issue::Unsupported,
            Issue::Duplicate,
            Issue::Unavailable,
            Issue::NotInstalled,
            Issue::Unrelated,
            Issue::Unchanged,
        ] {
            check(copy::reason(loc, issue));
        }
        check(copy::default_choice(loc));
        check(copy::value(loc, None));
        check(copy::value(loc, Some("")));
    }
}

use libadwaita::prelude::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    time::{Duration, Instant},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("nd-console-review-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let fixture = Self(root);
        for (name, value) in [
            (
                "etc/vconsole.conf",
                "# private-fixture\nKEYMAP=us\nXKBLAYOUT=fr\n",
            ),
            ("usr/share/kbd/keymaps/pc/us.map", "map"),
            ("usr/share/kbd/keymaps/pc/de.map", "map"),
            ("usr/share/kbd/consolefonts/example.psfu.gz", "font"),
        ] {
            let file = fixture.0.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, value).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fixture
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut found = Vec::new();
    let mut cursor = root.first_child();
    while let Some(node) = cursor {
        cursor = node.next_sibling();
        if let Ok(item) = node.clone().downcast::<T>() {
            found.push(item);
        } else {
            found.extend(find(&node));
        }
    }
    found
}
fn until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(6);
    let main = glib::MainContext::default();
    while !ready() {
        assert!(
            Instant::now() < end,
            "private console controls did not settle"
        );
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn button(root: &impl IsA<gtk4::Widget>, title: &str) -> gtk4::Button {
    find::<gtk4::Button>(root)
        .into_iter()
        .find(|b| b.label().as_deref() == Some(title))
        .unwrap_or_else(|| panic!("Missing button {title}"))
}

#[test]
fn mapped_console_review_requires_the_same_selection_and_opening() {
    let fixture = Fixture::new();
    crate::run_on_adw_test_thread(move || {
        let (preview, _) = StudioRuntime::initialize_fast(true).unwrap();
        let runtime = preview.with_config_fixture(&fixture.0);
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            niridesk_ipc::StudioTab::Appearance,
        );
        for loc in UiLocale::ALL {
            let window = libadwaita::Window::builder()
                .default_width(640)
                .default_height(480)
                .build();
            let parent = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            append_panel(&parent, &runtime, &coord, loc, Field::Keymap);
            let check = button(&parent, tr(loc, "检查控制台设置", "Check console settings"));
            host.set_child(Some(&parent));
            window.set_content(Some(&host));
            window.present();
            until(|| check.is_mapped());
            assert!(find::<gtk4::DropDown>(&parent).is_empty());
            check.emit_clicked();
            assert!(!check.is_sensitive());
            until(|| check.is_sensitive());
            let menus = find::<gtk4::DropDown>(&parent);
            assert_eq!(menus.len(), 2);
            assert!(parent.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            let menu = &menus[0];
            assert!(menu.enables_search() && menu.has_css_class("nd-user-content"));
            assert_eq!(menu.selected(), 0);
            let review = button(&parent, tr(loc, "预览", "Review"));
            assert!(!review.is_sensitive());
            for action in 0..3 {
                menu.set_selected(2);
                assert!(review.is_sensitive());
                review.emit_clicked();
                until(|| window.visible_dialog().is_some());
                let dialog = window
                    .visible_dialog()
                    .unwrap()
                    .downcast::<libadwaita::AlertDialog>()
                    .unwrap();
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert!(dialog.body().contains("us") && dialog.body().contains("de"));
                assert!(!dialog.body().contains("private-fixture"));
                if action == 0 {
                    button(&dialog, tr(loc, "取消", "Cancel")).emit_clicked();
                } else {
                    if action == 1 {
                        menu.set_selected(1);
                    } else {
                        parent.set_visible(false);
                    }
                    button(&dialog, tr(loc, "授权并保存", "Authorize and save")).emit_clicked();
                }
                until(|| window.visible_dialog().is_none());
                assert!(check.is_sensitive());
                assert!(
                    find::<gtk4::Label>(&parent)
                        .iter()
                        .all(|l| !l.text().contains("private-fixture"))
                );
            }
            assert!(find::<gtk4::DropDown>(&parent).is_empty());
            let weak = menu.downgrade();
            drop(menus);
            drop(review);
            window.set_content(gtk4::Widget::NONE);
            host.set_child(gtk4::Widget::NONE);
            window.close();
            until(|| weak.upgrade().is_none());
            eprintln!("CONSOLE_REVIEW_MAPPED_OK");
        }
    });
}
