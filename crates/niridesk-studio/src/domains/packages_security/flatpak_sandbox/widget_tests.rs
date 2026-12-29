//! Exercise real GTK controls against invented installation metadata. The
//! runtime is permanently read-only. No host inventory or application runs.

use gtk4::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{FlatpakAppInfo, FlatpakAppsReport, FlatpakPermissions, FlatpakScope};
use std::rc::Rc;

use super::{card_build::attach, inspector::Details};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

fn inspect_widgets(widget: &gtk4::Widget, counts: &mut (usize, usize)) {
    if let Some(button) = widget.downcast_ref::<gtk4::Button>() {
        counts.0 += 1;
        assert!(!button.is_sensitive());
    }
    if let Some(switch) = widget.downcast_ref::<gtk4::Switch>() {
        counts.1 += 1;
        assert!(!switch.is_sensitive());
    }
    if let Some(expander) = widget.downcast_ref::<gtk4::Expander>() {
        expander.set_expanded(true);
    }
    let mut child = widget.first_child();
    while let Some(w) = child {
        child = w.next_sibling();
        inspect_widgets(&w, counts);
    }
}

#[test]
fn flatpak_preview_and_live_layout_remain_narrow_and_release_callbacks() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::PackagesSecurity,
        );
        let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
        let app = FlatpakAppInfo {
            app_id: format!("org.example.{}", "d".repeat(180)),
            name: "应用 Demo ".repeat(25),
            arch: "x86_64".into(),
            branch: "stable".into(),
            version: "2.0".into(),
            scope: FlatpakScope::Named("long".repeat(40)),
            size: "1 MB".into(),
            origin: "example".into(),
            active: "abcdef012345".into(),
        };
        let permissions = FlatpakPermissions {
            app_id: app.app_id.clone(),
            has_user_overrides: true,
            all_devices: true,
            fs_host: true,
            host_read_only: true,
            raw_effective: format!("[Context]\nfilesystems=/{}:ro;", "x".repeat(500)),
            raw_overrides: "[Context]\nshared=network;".into(),
            ..Default::default()
        };
        for loc in UiLocale::ALL {
            let (card, view) = attach(
                &runtime,
                &coord,
                loc,
                Rc::new(|| panic!("preview must not sync")),
            );
            assert!(!view.refresh.upgrade().unwrap().is_sensitive());
            assert!(!view.update.upgrade().unwrap().is_sensitive());
            let before = view.epoch.get();
            let user = FlatpakAppInfo {
                scope: FlatpakScope::User,
                ..app.clone()
            };
            view.loaded(FlatpakAppsReport {
                flatpak_installed: true,
                error: None,
                apps: vec![app.clone(), user.clone()],
            });
            assert!(view.epoch.get() > before);
            assert_eq!(view.selected.borrow().as_ref(), Some(&app));
            view.render_details(&Details {
                app: &app,
                permissions: &permissions,
                editable: true,
                can_reset: true,
                redo: Some(false),
                peer_count: 2,
            });
            let mut counts = (0, 0);
            inspect_widgets(view.inspector.upgrade().unwrap().upcast_ref(), &mut counts);
            assert_eq!(counts, (4, 10));
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Flatpak card {loc:?} minimum width {width}");
            assert!(width <= 728);
            view.loaded(FlatpakAppsReport {
                flatpak_installed: true,
                error: None,
                apps: vec![user],
            });
            assert!(
                view.selected.borrow().is_none(),
                "removed system deployment must not select the user's copy"
            );
            let weak = Rc::downgrade(&view);
            drop(view);
            drop(card);
            assert!(
                weak.upgrade().is_none(),
                "controller must not outlive the toolbar"
            );
        }
    });
}
