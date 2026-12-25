//! Left gallery column builder for `"wallpapers-gallery"`: paginated `FlowBox` scroll viewport,
//! empty-filter state placeholder, and load-more button.
//!
//! - **Owns**: [`GalleryGridParts`] and [`build_grid_pane`].
//! - **Does NOT own**: tile population or scroll pagination wiring (`grid_inspector/`,
//!   `actions_import/filter_controls.rs`), toolbar controls (`toolbar.rs`), or inspector pane
//!   (`inspector_pane.rs`).
//! - **Safety**: zero `unsafe`, zero panicking production paths.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{safe_icon, set_pointer};

/// Pre-built left-hand gallery column widgets for `wallpapers-gallery`.
pub(super) struct GalleryGridParts {
    pub(super) col: gtk4::Box,
    pub(super) scroll: gtk4::ScrolledWindow,
    pub(super) flow: gtk4::FlowBox,
    pub(super) empty_box: gtk4::Box,
    pub(super) empty_lbl: gtk4::Label,
    pub(super) clear_filters_btn: gtk4::Button,
    pub(super) load_more_btn: gtk4::Button,
}

/// Build the left gallery column containing the empty-filter state, scrollable 4-column `FlowBox`,
/// and hidden-by-default pagination button.
pub(super) fn build_grid_pane(loc: UiLocale) -> GalleryGridParts {
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(460)
        .max_content_height(540)
        .hexpand(true)
        .build();
    scroll.add_css_class("nd-inset");

    let flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(1)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(8)
        .row_spacing(8)
        .homogeneous(true)
        .hexpand(true)
        .valign(gtk4::Align::Start)
        .build();
    flow.add_css_class("nd-tile-grid");
    scroll.set_child(Some(&flow));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    col.set_hexpand(true);

    let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    empty_box.add_css_class("nd-inset");
    empty_box.set_hexpand(true);
    empty_box.set_vexpand(true);
    empty_box.set_valign(gtk4::Align::Center);
    empty_box.set_halign(gtk4::Align::Center);
    empty_box.set_margin_top(24);
    empty_box.set_margin_bottom(24);
    empty_box.set_margin_start(16);
    empty_box.set_margin_end(16);

    let empty_icon = safe_icon(Some("edit-find-symbolic"), "image-missing-symbolic");
    empty_icon.set_pixel_size(32);
    let empty_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前筛选条件没有匹配的壁纸。",
        "No wallpapers match the current filters.",
    )));
    empty_lbl.add_css_class("nd-section-title");
    empty_lbl.set_wrap(true);
    empty_lbl.set_justify(gtk4::Justification::Center);
    let clear_filters_btn = gtk4::Button::with_label(tr(loc, "清除筛选条件", "Clear Filters"));
    clear_filters_btn.add_css_class("nd-action-primary");
    clear_filters_btn.set_halign(gtk4::Align::Center);
    set_pointer(&clear_filters_btn);
    empty_box.append(&empty_icon);
    empty_box.append(&empty_lbl);
    empty_box.append(&clear_filters_btn);
    empty_box.set_visible(false);

    col.append(&empty_box);
    col.append(&scroll);

    let load_more_btn = gtk4::Button::with_label(tr(loc, "加载更多壁纸", "Load More Wallpapers"));
    load_more_btn.add_css_class("nd-pill-btn");
    load_more_btn.set_visible(false);
    set_pointer(&load_more_btn);
    col.append(&load_more_btn);

    GalleryGridParts {
        col,
        scroll,
        flow,
        empty_box,
        empty_lbl,
        clear_filters_btn,
        load_more_btn,
    }
}
