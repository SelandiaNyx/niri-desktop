//! Responsive tile grid, 2-column form grid, pill button, box clearing,
//! and accessible labeled-field layout helpers.
//!
//! Responsibilities:
//! - Provide `build_tile_grid`, `append_tile_to_grid`, and `build_form_grid`.
//! - Provide `make_pill_button`, `set_pill_active`, `clear_box_children`, and `labeled_field`.
//!
//! Does NOT own domain data binding, tile contents, or CSS stylesheet definitions.

use gtk4::prelude::*;

use crate::domains::widgets_kit::set_pointer;

pub(super) fn clamp_grid_max_cols(max_cols: u32) -> u32 {
    max_cols.max(1)
}

pub(super) fn normalize_min_child_width(min_child_w: i32) -> Option<i32> {
    (min_child_w > 0).then_some(min_child_w)
}

/// Build a responsive homogeneous tile grid (`FlowBox`) with zero extra `FlowBoxChild` chrome.
/// Use [`append_tile_to_grid`] to insert tiles with non-focusable wrappers (clean Tab navigation).
///
/// **GTK4 `FlowBox` natural-width note**: `FlowBox` computes columns from children's *natural*
/// width. Any ellipsized `Label` inside a tile must call `set_max_width_chars(N)` (e.g. `22..28`)
/// so long device/package names never inflate natural width and collapse a 2- or 3-column grid
/// into 1 column with extra vertical whitespace.
pub fn build_tile_grid(max_cols: u32) -> gtk4::FlowBox {
    let grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(clamp_grid_max_cols(max_cols))
        .column_spacing(8)
        .row_spacing(8)
        .hexpand(true)
        .build();
    grid.add_css_class("nd-tile-grid");
    grid
}

/// Insert a tile widget into a [`build_tile_grid`] `FlowBox`, setting an optional minimum width
/// (`min_child_w > 0`) for automatic reflow and marking its `FlowBoxChild` wrapper unfocusable.
pub fn append_tile_to_grid(
    grid: &gtk4::FlowBox,
    child: &impl IsA<gtk4::Widget>,
    min_child_w: i32,
) {
    if let Some(width) = normalize_min_child_width(min_child_w) {
        child.set_size_request(width, -1);
    }
    let fb_child = gtk4::FlowBoxChild::new();
    fb_child.set_focusable(false);
    fb_child.set_child(Some(child));
    grid.insert(&fb_child, -1);
}

/// Build a canonical 2-column form grid (`column_spacing 16`, `row_spacing 8`, homogeneous columns).
pub fn build_form_grid() -> gtk4::Grid {
    gtk4::Grid::builder()
        .column_spacing(16)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build()
}

/// Build a pill action/filter button (`.nd-pill-btn`), optionally marked `.active`.
pub fn make_pill_button(label: &str, active: bool) -> gtk4::Button {
    let b = gtk4::Button::with_label(label);
    b.add_css_class("nd-pill-btn");
    if active {
        b.add_css_class("active");
    }
    set_pointer(&b);
    b
}

/// Toggle the `.active` CSS class on a pill button created by [`make_pill_button`].
pub fn set_pill_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

/// Remove all direct child widgets from a `gtk4::Box`.
pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

/// Stack a caption label above a control widget and link them via `Relation::LabelledBy`.
pub fn labeled_field(label: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    widget.upcast_ref::<gtk4::Widget>().update_relation(&[
        gtk4::accessible::Relation::LabelledBy(&[lbl.upcast_ref::<gtk4::Accessible>()]),
    ]);
    col.append(&lbl);
    col.append(widget);
    col
}
