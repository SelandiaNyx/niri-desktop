//! Headless GTK helpers shared by the network review tests. No runtime,
//! connection service, interface or user setting is accessed by these views.

use gtk4::prelude::*;
use libadwaita::prelude::*;
use std::time::{Duration, Instant};

pub(super) fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut found = vec![];
    let mut cursor = root.first_child();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        if let Ok(item) = child.clone().downcast::<T>() {
            found.push(item);
        } else {
            found.extend(find(&child));
        }
    }
    found
}

pub(super) fn until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(6);
    let main = glib::MainContext::default();
    while !ready() {
        assert!(Instant::now() < end, "network controls did not settle");
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(super) fn button(root: &impl IsA<gtk4::Widget>, title: &str) -> gtk4::Button {
    find::<gtk4::Button>(root)
        .into_iter()
        .find(|b| b.label().as_deref() == Some(title))
        .unwrap_or_else(|| panic!("Missing button {title}"))
}

pub(super) struct Host {
    pub window: libadwaita::Window,
    pub parent: gtk4::Button,
}

impl Host {
    pub fn new() -> Self {
        let window = libadwaita::Window::builder()
            .default_width(650)
            .default_height(620)
            .build();
        let parent = gtk4::Button::new();
        window.set_content(Some(&parent));
        window.present();
        until(|| parent.is_mapped());
        Self { window, parent }
    }

    pub fn show(&self, dialog: &libadwaita::AlertDialog) {
        dialog.present(Some(&self.parent));
        until(|| dialog.is_mapped() && self.window.visible_dialog().is_some());
        assert!(self.parent.is_mapped());
        assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
        assert_eq!(dialog.close_response(), "cancel");
        assert!(!dialog.is_heading_use_markup() && !dialog.is_body_use_markup());
        assert!(dialog.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
    }

    pub fn dismissed(&self) {
        until(|| self.window.visible_dialog().is_none());
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.window.destroy();
    }
}
