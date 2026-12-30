//! Wi-Fi preview checks for both Studio locales. Build the real existing
//! card with the read-only runtime. No service, network or display name
//! belongs to a host session here.

use super::*;
use niridesk_ipc::StudioTab;

fn descendants(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    let mut result = vec![];
    let mut cursor = root.first_child();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        result.extend(descendants(&child));
        result.push(child);
    }
    result
}

#[test]
fn preview_distinguishes_refresh_and_scan_and_cannot_prompt_for_passwords() {
    crate::run_on_adw_test_thread(|| {
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            StudioTab::NetworkRemote,
        );
        let (runtime, initial) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            let badge = gtk4::Label::new(None);
            let hooks = NetSyncHooks::new(&badge);
            let card =
                build_wifi_and_interfaces_card(&runtime, &initial, &coord, &badge, &hooks, loc);
            let weak = card.downgrade();
            let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "Wi-Fi minimum width {width}");
            let mut found = [false; 4];
            for item in descendants(&card) {
                assert!(!item.is::<gtk4::PasswordEntry>());
                if let Some(switch) = item.downcast_ref::<gtk4::Switch>() {
                    assert!(!switch.is_sensitive());
                    found[0] = true;
                }
                let Some(btn) = item.downcast_ref::<gtk4::Button>() else {
                    continue;
                };
                let label = btn.label();
                for (i, expected) in [
                    tr(loc, "刷新", "Refresh"),
                    tr(loc, "扫描", "Scan"),
                    tr(loc, "断开无线", "Disconnect"),
                ]
                .iter()
                .enumerate()
                {
                    if label.as_deref() == Some(*expected) {
                        assert!(!btn.is_sensitive());
                        found[i + 1] = true;
                    }
                }
            }
            assert!(found.iter().all(|found| *found));
            assert!(hooks.refresh_wifi.borrow().is_none());
            hooks.trigger_wifi();
            drop(card);
            assert!(weak.upgrade().is_none());
            eprintln!("WIFI_PREVIEW_GTK_COMPLETED min_width={width}");
        }
    });
}

#[test]
fn wifi_refresh_hook_is_weak_and_clearable_during_dispatch() {
    use std::{cell::Cell, rc::Rc};
    let hooks = NetSyncHooks::default();
    let count = Rc::new(Cell::new(0));
    let calls = count.clone();
    let pending = hooks.clone();
    let listener: Rc<dyn Fn()> = Rc::new(move || {
        calls.set(calls.get() + 1);
        pending.clear_hooks();
    });
    *hooks.refresh_wifi.borrow_mut() = Some(Rc::downgrade(&listener));
    hooks.trigger_wifi();
    hooks.trigger_wifi();
    assert_eq!(count.get(), 1);
    assert!(hooks.refresh_wifi.borrow().is_none());
    *hooks.refresh_wifi.borrow_mut() = Some(Rc::downgrade(&listener));
    drop(listener);
    hooks.trigger_wifi();
    assert_eq!(count.get(), 1);
}
