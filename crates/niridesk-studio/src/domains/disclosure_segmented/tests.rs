//! Focused unit tests for `disclosure_segmented` submodules (`list_rows`, `segmented`,
//! `disclosure`, and `grids_controls`).
//!
//! Responsibilities:
//! - Verify GTK4 widget structure, CSS classes, tooltips, and weak-reference lifecycle safety
//!   using `crate::run_on_adw_test_thread`.
//! - Exercise pure-Rust disclosure icon, tile-grid boundary clamping, and segmented guard helpers
//!   with zero GTK display initialization.
//! - Confirm `SegmentedControl` suppression semantics, `WeakSegmentedControl` post-drop no-ops,
//!   and `build_disclosure` ancestor-chain preservation across collapse/expand transitions.
//!
//! Does NOT touch host configuration files, D-Bus services, or real Studio windows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;

use super::disclosure::disclosure_icon_name;
use super::grids_controls::{clamp_grid_max_cols, normalize_min_child_width};
use super::segmented::{is_callback_allowed, should_activate_option};
use super::*;

fn find_toggle_buttons(container: &gtk4::Box) -> Vec<gtk4::ToggleButton> {
    let mut out = Vec::new();
    let mut cur = container.first_child();
    while let Some(child) = cur {
        if let Ok(btn) = child.clone().downcast::<gtk4::ToggleButton>() {
            out.push(btn);
        }
        cur = child.next_sibling();
    }
    out
}

fn find_disclosure_parts(
    disc: &gtk4::Box,
) -> (Option<gtk4::ToggleButton>, Option<gtk4::Revealer>, Option<gtk4::Image>) {
    let mut toggle = None;
    let mut revealer = None;
    let mut arrow = None;
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Ok(btn) = child.clone().downcast::<gtk4::ToggleButton>() {
            if let Some(hdr) = btn.child()
                && let Some(first) = hdr.first_child()
            {
                arrow = first.downcast::<gtk4::Image>().ok();
            }
            toggle = Some(btn);
        } else if let Ok(rev) = child.clone().downcast::<gtk4::Revealer>() {
            revealer = Some(rev);
        }
        cur = child.next_sibling();
    }
    (toggle, revealer, arrow)
}

#[test]
fn list_rows_radio_dot_and_group_label_contracts() {
    crate::run_on_adw_test_thread(|| {
        let list = build_list();
        assert!(list.has_css_class("nd-list"));
        assert!(list.hexpands());

        let static_row = build_list_row(Some("preferences-system-symbolic"), "Title", None, false);
        assert!(static_row.button.is_none());
        assert!(static_row.subtitle.is_none());
        assert!(static_row.root.has_css_class("nd-row"));
        assert_eq!(static_row.title.tooltip_text().as_deref(), Some("Title"));
        assert_eq!(static_row.title.ellipsize(), pango::EllipsizeMode::End);
        assert_eq!(static_row.title.width_chars(), 1);

        let active_row = build_list_row(None, "Action", Some("Detail text"), true);
        assert!(active_row.button.is_some());
        assert!(active_row.root.has_css_class("nd-row"));
        let sub = active_row.subtitle.as_ref();
        assert!(sub.is_some());
        assert_eq!(
            sub.and_then(|s| s.tooltip_text()).as_deref(),
            Some("Detail text")
        );

        let dot_on = build_radio_dot(true);
        assert!(dot_on.has_css_class("nd-radio-dot"));
        assert!(dot_on.has_css_class("active"));
        let dot_off = build_radio_dot(false);
        assert!(dot_off.has_css_class("nd-radio-dot"));
        assert!(!dot_off.has_css_class("active"));

        let grp = build_group_label("GROUP");
        assert!(grp.has_css_class("nd-group-label"));
        assert_eq!(grp.halign(), gtk4::Align::Start);
    });
}

#[test]
fn segmented_control_suppresses_programmatic_updates_and_weak_handle_survives_drop() {
    crate::run_on_adw_test_thread(|| {
        let seen = Rc::new(RefCell::new(Vec::<u8>::new()));
        let seen_c = Rc::clone(&seen);
        let seg = build_segmented(
            &[
                (1_u8, "Alpha", Some("First")),
                (2_u8, "Beta", None),
                (3_u8, "Gamma", Some("Third")),
            ],
            1,
            move |v| seen_c.borrow_mut().push(v),
        );
        assert!(seg.container.has_css_class("nd-segmented"));
        assert!(seg.container.has_css_class("linked"));

        let buttons = find_toggle_buttons(&seg.container);
        assert_eq!(buttons.len(), 3);
        assert!(buttons[0].is_active());
        assert!(!buttons[1].is_active());
        assert_eq!(buttons[0].tooltip_text().as_deref(), Some("First"));
        assert_eq!(buttons[1].tooltip_text(), None);

        // Programmatic update suppresses callback.
        seg.set_active(2);
        assert!(buttons[1].is_active());
        assert!(seen.borrow().is_empty());

        // Interactive toggle fires callback with new value.
        buttons[2].set_active(true);
        assert_eq!(*seen.borrow(), vec![3]);

        // Label/tooltip/sensitivity mutations target the exact option.
        seg.set_option_label(2, "Beta*");
        assert_eq!(buttons[1].label().as_deref(), Some("Beta*"));
        seg.set_option_tooltip(2, Some("Updated"));
        assert_eq!(buttons[1].tooltip_text().as_deref(), Some("Updated"));
        seg.set_option_sensitive(2, false);
        assert!(!buttons[1].is_sensitive());
        assert!(buttons[0].is_sensitive());
        seg.set_sensitive(false);
        assert!(buttons.iter().all(|b| !b.is_sensitive()));
        seg.set_sensitive(true);
        assert!(buttons.iter().all(|b| b.is_sensitive()));

        // Weak handle mutates live widgets and suppresses callback on set_active.
        let weak = seg.downgrade();
        weak.set_active(1);
        assert!(buttons[0].is_active());
        assert_eq!(*seen.borrow(), vec![3]);
        weak.set_option_sensitive(3, false);
        assert!(!buttons[2].is_sensitive());
        weak.set_option_tooltip(1, Some("Weak tip"));
        assert_eq!(buttons[0].tooltip_text().as_deref(), Some("Weak tip"));
        weak.set_sensitive(false);
        assert!(buttons.iter().all(|b| !b.is_sensitive()));

        // Drop all strong references; WeakSegmentedControl methods must safely no-op.
        drop(buttons);
        drop(seg);
        weak.set_active(2);
        weak.set_option_sensitive(2, true);
        weak.set_sensitive(true);
        weak.set_option_tooltip(2, None);
    });
}

#[test]
fn disclosure_syncs_state_preserves_parent_chain_and_handles_plain_box() {
    crate::run_on_adw_test_thread(|| {
        let child = gtk4::Label::new(Some("Inner content"));
        let disc = build_disclosure("Advanced", Some("2"), false, &child);
        assert!(disc.has_css_class("nd-disclosure"));
        assert!(!is_disclosure_expanded(&disc));

        // Child stays parented to `disc` even while collapsed (regression guard for GtkExpander).
        let mut cursor = Some(child.clone().upcast::<gtk4::Widget>());
        let mut reached_disc = false;
        while let Some(w) = cursor {
            if w == disc.clone().upcast::<gtk4::Widget>() {
                reached_disc = true;
                break;
            }
            cursor = w.parent();
        }
        assert!(reached_disc, "collapsed disclosure must retain child parent chain");

        let (toggle, revealer, arrow) = find_disclosure_parts(&disc);
        let (Some(toggle), Some(revealer), Some(arrow)) = (toggle, revealer, arrow) else {
            panic!("disclosure must contain ToggleButton, Revealer, and header Image");
        };
        assert!(!toggle.is_active());
        assert!(!revealer.reveals_child());
        assert_eq!(arrow.icon_name().as_deref(), Some("pan-end-symbolic"));

        // Verify optional badge class wiring inside header.
        let mut found_badge = false;
        let mut hdr_child = toggle.child().and_then(|c| c.first_child());
        while let Some(w) = hdr_child {
            if w.has_css_class("nd-badge") && w.has_css_class("nd-tabular") {
                found_badge = true;
            }
            hdr_child = w.next_sibling();
        }
        assert!(found_badge);

        // Programmatic expand synchronizes toggle + revealer + arrow.
        set_disclosure_expanded(&disc, true);
        assert!(is_disclosure_expanded(&disc));
        assert!(toggle.is_active());
        assert!(revealer.reveals_child());
        assert_eq!(arrow.icon_name().as_deref(), Some("pan-down-symbolic"));

        // Toggling the header collapses both revealer and arrow.
        toggle.set_active(false);
        assert!(!is_disclosure_expanded(&disc));
        assert!(!revealer.reveals_child());
        assert_eq!(arrow.icon_name().as_deref(), Some("pan-end-symbolic"));

        // Plain box with no Revealer safely returns false / no-ops.
        let plain = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        assert!(!is_disclosure_expanded(&plain));
        set_disclosure_expanded(&plain, true);
        assert!(!is_disclosure_expanded(&plain));
    });
}

#[test]
fn grids_pills_clear_box_and_labeled_field_contracts() {
    crate::run_on_adw_test_thread(|| {
        let grid = build_tile_grid(0);
        assert!(grid.has_css_class("nd-tile-grid"));
        assert_eq!(grid.max_children_per_line(), 1);
        assert!(grid.is_homogeneous());

        let tile = gtk4::Label::new(Some("Tile"));
        append_tile_to_grid(&grid, &tile, 180);
        assert_eq!(tile.width_request(), 180);
        let fb_child = tile.parent().and_then(|p| p.downcast::<gtk4::FlowBoxChild>().ok());
        assert!(fb_child.is_some());
        assert!(!fb_child.is_some_and(|c| c.is_focusable()));

        let form = build_form_grid();
        assert_eq!(form.column_spacing(), 16);
        assert_eq!(form.row_spacing(), 8);
        assert!(form.is_column_homogeneous());

        let pill = make_pill_button("Filter", false);
        assert!(pill.has_css_class("nd-pill-btn"));
        assert!(!pill.has_css_class("active"));
        set_pill_active(&pill, true);
        assert!(pill.has_css_class("active"));
        set_pill_active(&pill, false);
        assert!(!pill.has_css_class("active"));

        let box_c = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        box_c.append(&gtk4::Label::new(Some("A")));
        box_c.append(&gtk4::Label::new(Some("B")));
        clear_box_children(&box_c);
        assert!(box_c.first_child().is_none());

        let entry = gtk4::Entry::new();
        let field = labeled_field("Name", &entry);
        let count = Cell::new(0_u32);
        let mut cur = field.first_child();
        while let Some(w) = cur {
            count.set(count.get() + 1);
            cur = w.next_sibling();
        }
        assert_eq!(count.get(), 2);
    });
}

#[test]
fn pure_disclosure_icon_name_maps_both_states() {
    let expanded = disclosure_icon_name(true);
    let collapsed = disclosure_icon_name(false);
    assert_eq!(expanded, "pan-down-symbolic");
    assert_eq!(collapsed, "pan-end-symbolic");
    assert_ne!(expanded, collapsed);
    assert!(expanded.ends_with("-symbolic"));
    assert!(collapsed.ends_with("-symbolic"));
}

#[test]
fn pure_tile_grid_column_and_min_width_boundaries() {
    assert_eq!(clamp_grid_max_cols(0), 1);
    assert_eq!(clamp_grid_max_cols(1), 1);
    assert_eq!(clamp_grid_max_cols(2), 2);
    assert_eq!(clamp_grid_max_cols(4), 4);
    assert_eq!(clamp_grid_max_cols(u32::MAX), u32::MAX);

    assert_eq!(normalize_min_child_width(i32::MIN), None);
    assert_eq!(normalize_min_child_width(-1), None);
    assert_eq!(normalize_min_child_width(0), None);
    assert_eq!(normalize_min_child_width(1), Some(1));
    assert_eq!(normalize_min_child_width(180), Some(180));
    assert_eq!(normalize_min_child_width(i32::MAX), Some(i32::MAX));
}

#[test]
fn pure_segmented_activation_and_callback_guards() {
    assert!(should_activate_option(0_usize, 0_usize, false));
    assert!(!should_activate_option(0_usize, 0_usize, true));
    assert!(!should_activate_option(0_usize, usize::MAX, false));
    assert!(!should_activate_option(0_usize, usize::MAX, true));

    assert!(should_activate_option("", "", false));
    assert!(should_activate_option("选项一", "选项一", false));
    assert!(!should_activate_option("选项一", "选项二", false));
    assert!(should_activate_option(
        "\u{202E}rtl\u{202C}",
        "\u{202E}rtl\u{202C}",
        false
    ));
    assert!(!should_activate_option(
        "\u{202E}rtl\u{202C}",
        "rtl",
        false
    ));

    assert!(!is_callback_allowed(true, true));
    assert!(!is_callback_allowed(true, false));
    assert!(!is_callback_allowed(false, false));
    assert!(is_callback_allowed(false, true));
}
