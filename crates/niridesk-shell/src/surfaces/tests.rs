//! Unit tests for shared `surfaces/` lifecycle, monitor selection, tooltip disarm, and weak refs.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use super::{
    animate_revealer_open, disarm_window_tooltip_query, retire_and_destroy_transient_window,
    select_preferred_monitor_index, trigger_reliable_focus_grab,
};

#[test]
fn preferred_monitor_selection_handles_empty_and_multi_monitor() {
    assert_eq!(select_preferred_monitor_index(&[]), None);
    assert_eq!(
        select_preferred_monitor_index(&[(false, true), (false, false)]),
        None
    );
    assert_eq!(
        select_preferred_monitor_index(&[(false, true), (true, false), (true, true)]),
        Some(2)
    );
    assert_eq!(
        select_preferred_monitor_index(&[(false, true), (true, false)]),
        Some(1)
    );
}

#[test]
fn retire_and_destroy_transient_window_is_safe_offscreen() {
    crate::run_on_gtk_test_thread(|| {
        let win = gtk4::Window::new();
        win.set_decorated(false);
        retire_and_destroy_transient_window(win.clone());
        assert!(!win.can_target());
        assert_eq!(win.opacity(), 0.0);
    });
}

#[test]
fn disarm_window_tooltip_query_clears_targeting_safely_offscreen() {
    crate::run_on_gtk_test_thread(|| {
        let win = gtk4::Window::new();
        win.set_decorated(false);
        assert!(win.can_target());
        disarm_window_tooltip_query(&win);
        assert!(!win.can_target());

        if crate::init_gtk_test_display() {
            win.set_can_target(true);
            WidgetExt::realize(&win);
            disarm_window_tooltip_query(&win);
            assert!(!win.can_target());
            WidgetExt::unrealize(&win);
        }
    });
}

#[test]
fn focus_grab_and_revealer_callbacks_use_weak_refs_without_pinning_widgets() {
    crate::run_on_gtk_test_thread(|| {
        let entry_weak = {
            let entry = gtk4::Entry::new();
            let weak = entry.downgrade();
            let pending = Rc::new(Cell::new(false));
            trigger_reliable_focus_grab(&entry, &pending);
            assert!(pending.get());
            drop(entry);
            weak
        };
        assert!(
            entry_weak.upgrade().is_none(),
            "trigger_reliable_focus_grab must not retain strong refs to target widget"
        );

        let revealer_weak = {
            let revealer = gtk4::Revealer::new();
            let weak = revealer.downgrade();
            let anim_gen = Rc::new(Cell::new(0));
            animate_revealer_open(&revealer, 140, false, &anim_gen);
            assert_eq!(anim_gen.get(), 1);
            drop(revealer);
            weak
        };
        assert!(
            revealer_weak.upgrade().is_none(),
            "animate_revealer_open must not retain strong refs to revealer widget"
        );
    });
}
