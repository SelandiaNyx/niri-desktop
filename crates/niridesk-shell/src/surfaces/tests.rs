//! Unit tests for shared `surfaces/` lifecycle, monitor selection, tooltip disarm, and weak refs.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use super::{
    animate_revealer_open, decode_file_to_rgba_bounded, disarm_window_tooltip_query,
    pixbuf_rows_to_rgba_checked, retire_and_destroy_transient_window,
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

#[test]
fn pixbuf_rows_to_rgba_checked_handles_all_channel_layouts_and_rejects_invalid() {
    // 1-channel grayscale with padded rowstride (2x2, stride 4)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[12, 200, 0, 0, 64, 255, 0, 0], 2, 2, 1, 4),
        Some(vec![
            12, 12, 12, 255, 200, 200, 200, 255, 64, 64, 64, 255, 255, 255, 255, 255,
        ])
    );
    // 2-channel gray+alpha (2x1, stride 4)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[42, 128, 250, 0], 2, 1, 2, 4),
        Some(vec![42, 42, 42, 128, 250, 250, 250, 0])
    );
    // 3-channel RGB (1x1)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[1, 2, 3], 1, 1, 3, 3),
        Some(vec![1, 2, 3, 255])
    );
    // 4-channel RGBA (1x1)
    assert_eq!(
        pixbuf_rows_to_rgba_checked(&[4, 5, 6, 7], 1, 1, 4, 4),
        Some(vec![4, 5, 6, 7])
    );
    // Reject invalid dimensions, channel counts, short stride, and truncated buffers
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 0, 1, 3, 0), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[], 1, 0, 3, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1], 1, 1, 0, 0), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3, 4, 5], 1, 1, 5, 5), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2, 3], 2, 1, 3, 3), None);
    assert_eq!(pixbuf_rows_to_rgba_checked(&[1, 2], 1, 1, 3, 3), None);
}

#[test]
fn decode_file_to_rgba_bounded_rejects_missing_and_empty_files() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "niridesk-pixbuf-test-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("missing.png");
    let empty = dir.join("empty.png");
    std::fs::write(&empty, b"").unwrap();

    assert_eq!(decode_file_to_rgba_bounded(&missing, 64, 64, 1024), None);
    assert_eq!(decode_file_to_rgba_bounded(&empty, 64, 64, 1024), None);

    let _ = std::fs::remove_dir_all(&dir);
}
