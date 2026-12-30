//! Passive construction, explicit checks, hidden results and preview
//! lifetime. Only the injected fixture runs. No real devices are queried.

use super::*;
use niridesk_ipc::StudioTab;
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

#[test]
fn peripheral_rgb_private_widget_preview_lifetime() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::DisplayInput,
            );
            let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
            let card = build_hardware_rgb_card(&runtime, &coord, loc);
            let weak = card.downgrade();
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("Peripheral RGB {loc:?} width {width}");
            assert!(width <= 728);
            drop(card);
            assert!(weak.upgrade().is_none());
        }
    });
}

#[track_caller]
fn until(done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    let context = glib::MainContext::default();
    while !done() {
        assert!(Instant::now() < end, "mouse check did not settle");
        let _ = context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn inspection_needs_a_visible_click_and_drops_hidden_results() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                StudioTab::DisplayInput,
            );
            let (mut runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
            runtime.read_only_mode = false;
            let window = gtk4::Window::new();
            let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            let badge = gtk4::Label::new(None);
            let button = gtk4::Button::new();
            root.append(&badge);
            root.append(&button);
            root.append(&panel);
            window.set_child(Some(&root));
            CALLS.store(0, Ordering::SeqCst);
            devices::bind(
                &runtime,
                &coord,
                &panel,
                &badge,
                &button,
                || {
                    if CALLS.fetch_add(1, Ordering::SeqCst) == 1 {
                        return Err(std::io::Error::other("private HID details").into());
                    }
                    Ok(Vec::new())
                },
                loc,
            );
            button.emit_clicked();
            window.present();
            until(|| button.is_mapped());
            assert_eq!(badge.text(), tr(loc, "未检查", "Not checked"));
            assert_eq!(CALLS.load(Ordering::SeqCst), 0);

            button.emit_clicked();
            button.emit_clicked();
            assert!(!button.is_sensitive());
            // Invalidate the first request before GLib can deliver it.
            root.set_visible(false);
            until(|| !button.is_mapped() && CALLS.load(Ordering::SeqCst) > 0);
            assert_eq!(badge.text(), tr(loc, "未检查", "Not checked"));
            assert_eq!(CALLS.load(Ordering::SeqCst), 1);
            root.set_visible(true);
            until(|| button.is_mapped() && button.is_sensitive());

            button.emit_clicked();
            until(|| button.is_sensitive());
            assert_eq!(badge.text(), tr(loc, "扫描不可用", "Scan unavailable"));
            button.emit_clicked();
            until(|| button.is_sensitive());
            assert_eq!(badge.text(), tr(loc, "未确认鼠标接口", "No verified mouse"));
            assert_eq!(CALLS.load(Ordering::SeqCst), 3);
            assert_eq!(
                button.label().as_deref(),
                Some(tr(loc, "重新扫描", "Rescan"))
            );
            assert!(panel.first_child().is_some());
            window.close();
        }
    });
}
