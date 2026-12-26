//! Focused unit tests for `domains::coordinator` covering toast sanitization,
//! weak card lifecycle, re-entrant theme listeners, and `SourceId` cancellation.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

use super::hooks_and_toasts::sanitize_toast_text;
use super::scroll_math::{compute_centered_pill_x, compute_settled_scroll_y};
use super::DomainCoordinator;
use crate::runtime::ActiveThemeConfig;

#[test]
fn sanitize_toast_text_collapses_whitespace_before_control_and_strips_bidi() {
    assert_eq!(
        sanitize_toast_text("  Saved\r\n\tconfig\u{00A0}\u{2003}ok  "),
        "Saved config ok"
    );
    assert_eq!(
        sanitize_toast_text("bad\u{202E}name\u{0007}\u{2066}x\u{2069}\u{061C}\u{FEFF}!"),
        "badnamex!"
    );
    assert_eq!(sanitize_toast_text("Loading  …"), "Loading…");
    assert_eq!(
        sanitize_toast_text("当前设备未检测到对应硬件，该模块已自动隐藏"),
        "当前设备未检测到对应硬件，该模块已自动隐藏"
    );
    assert_eq!(
        sanitize_toast_text("Hardware not detected on this machine; section hidden."),
        "Hardware not detected on this machine; section hidden."
    );
    assert_eq!(sanitize_toast_text("\r\n\t\u{200E}\u{202E}"), "");
}

#[test]
fn scroll_math_handles_oversized_pill_and_zero_viewport() {
    assert_eq!(compute_settled_scroll_y(-20.0, 800.0, 400.0), 0.0);
    assert_eq!(compute_settled_scroll_y(16.0, 800.0, 400.0), 0.0);
    assert_eq!(compute_centered_pill_x(120.0, 450.0, 900.0, 400.0), 120.0);
    assert_eq!(compute_centered_pill_x(700.0, 450.0, 900.0, 400.0), 500.0);
    assert_eq!(compute_centered_pill_x(100.0, 80.0, 500.0, 0.0), 0.0);
    assert_eq!(compute_settled_scroll_y(f64::NAN, 800.0, 400.0), 0.0);
    assert_eq!(compute_settled_scroll_y(100.0, f64::MAX, -f64::MAX), 0.0);
    assert_eq!(compute_centered_pill_x(100.0, f64::NAN, 900.0, 400.0), 0.0);
    assert_eq!(compute_centered_pill_x(100.0, 80.0, f64::MAX, -f64::MAX), 0.0);
}

#[test]
fn coordinator_weak_cards_reentrant_theme_listener_and_source_cleanup() {
    crate::run_on_adw_test_thread(|| {
    let toast_overlay = libadwaita::ToastOverlay::new();
    let overlay_host = gtk4::Overlay::new();
    let coord = DomainCoordinator::new(toast_overlay, overlay_host, StudioTab::Home);
    let scroller = gtk4::ScrolledWindow::new();

    // Weak card registration must not keep dropped widgets alive.
    {
        let ephemeral = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        coord.set_building_tab(Some(StudioTab::Home));
        coord.register_card("ephemeral-card", &scroller, &ephemeral);
        assert!(coord.has_card("ephemeral-card"));
        assert_eq!(coord.registered_card_ids(), vec!["ephemeral-card"]);
    }
    assert!(!coord.has_card("ephemeral-card"));
    assert!(coord.registered_card_ids().is_empty());

    // Live card schedules scroll & flash sources which are cancelled on supersede and prune.
    let live_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    live_card.add_css_class("nd-domain-card");
    scroller.set_child(Some(&live_card));
    coord.set_building_tab(Some(StudioTab::Appearance));
    coord.register_card("live-card", &scroller, &live_card);
    coord.scroll_and_flash_card("live-card");
    assert_eq!(coord.scroll_sources.borrow().len(), 3);
    assert_eq!(coord.flash_sources.borrow().len(), 1);
    coord.scroll_and_flash_card("live-card");
    assert_eq!(coord.scroll_sources.borrow().len(), 3);
    assert_eq!(coord.flash_sources.borrow().len(), 1);

    coord.prune_tab(StudioTab::Appearance);
    assert!(!coord.has_card("live-card"));
    assert!(coord.flash_sources.borrow().is_empty());

    // Re-registering a card without a sub-tab route clears any prior stale route.
    let sw_hit = Rc::new(Cell::new(0_u32));
    let sw_hit_c = Rc::clone(&sw_hit);
    let sw_fn: super::SubtabSwitchFn = Rc::new(move |_| sw_hit_c.set(sw_hit_c.get() + 1));
    coord.register_card_in_subtab("live-card", &sw_fn, "tab-a", &scroller, &live_card);
    coord.reveal_card_subtab_silent("live-card");
    assert_eq!(sw_hit.get(), 1);
    coord.register_card("live-card", &scroller, &live_card);
    coord.reveal_card_subtab_silent("live-card");
    assert_eq!(sw_hit.get(), 1);

    // Re-entrant theme listener may register a new listener and clear without RefCell panic.
    let inner_fired = Rc::new(Cell::new(0_u32));
    let inner_fired_c = Rc::clone(&inner_fired);
    let coord_c = coord.clone();
    coord.on_theme_changed(move |_| {
        let count = Rc::clone(&inner_fired_c);
        coord_c.on_theme_changed(move |_| {
            count.set(count.get() + 1);
        });
    });
    let cfg = ActiveThemeConfig::from_files(
        &niridesk_sys::UserDesktopState::default(),
        &niridesk_sys::AppearanceConfigFile::default(),
        &niridesk_sys::LanguageConfigFile::default(),
        1.0,
    );
    coord.notify_theme_changed(&cfg);
    assert_eq!(inner_fired.get(), 0);
    coord.notify_theme_changed(&cfg);
    assert_eq!(inner_fired.get(), 1);

    let gen_before = coord.generation();
    coord.clear_for_rebuild();
    assert!(coord.generation() > gen_before);
    assert!(coord.scroll_sources.borrow().is_empty());
    assert!(coord.flash_sources.borrow().is_empty());
    });
}
