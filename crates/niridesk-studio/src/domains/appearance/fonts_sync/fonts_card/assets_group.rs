//! Icons & Cursor `.nd-list` group construction for Card `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Widget assembly for the XDG icon theme row (with symbolic icon
//!   preview strip and metadata caption) and the XCursor theme/size row (with preset pills and
//!   `16..=96 px` spinbutton), preserving `read_only_mode` tooltips.
//! - **Explicitly does NOT own**: Async probe execution (`snapshot.rs`), signal wiring
//!   (`fonts_actions.rs`), or font typography rows (`typography_group.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    build_group_label, build_list, configure_ellipsize, make_pill_button, safe_icon, set_pointer,
};

use super::super::helpers::{CURSOR_SIZE_PRESETS, make_searchable_dropdown};
use super::sanitize::{CURSOR_SIZE_MAX_PX, CURSOR_SIZE_MIN_PX};

/// GTK widgets built for the Icons & Cursor group of Card `"appearance-fonts-themes"`.
pub(super) struct AssetsWidgets {
    pub(super) icon_dd: gtk4::DropDown,
    pub(super) icon_meta_lbl: gtk4::Label,
    pub(super) icon_active_badge: gtk4::Label,
    pub(super) apply_icon_btn: gtk4::Button,
    pub(super) cursor_dd: gtk4::DropDown,
    pub(super) cursor_size_spin: gtk4::SpinButton,
    pub(super) cursor_active_badge: gtk4::Label,
    pub(super) apply_cursor_btn: gtk4::Button,
    pub(super) apply_size_btn: gtk4::Button,
    pub(super) size_pills: Rc<RefCell<Vec<(u32, gtk4::Button)>>>,
}

/// Build and append the Icons & Cursor `.nd-list` group to `body`.
pub(super) fn build_assets_group(
    body: &gtk4::Box,
    loc: UiLocale,
    read_only_mode: bool,
    ro_tip: &str,
) -> AssetsWidgets {
    body.append(&build_group_label(tr(loc, "图标与指针", "Icons & Cursor")));
    let assets_list = build_list();

    // Row 1: XDG Icon Theme
    let icon_row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    icon_row_box.add_css_class("nd-row");

    let (icon_hdr, icon_active_badge) = build_row_header(tr(loc, "XDG 图标主题", "XDG Icon Theme"));
    icon_row_box.append(&icon_hdr);

    let icon_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    icon_row.set_hexpand(true);
    let icon_dd = make_searchable_dropdown();
    let apply_icon_btn =
        build_primary_apply_button(tr(loc, "预览图标", "Review icons"), read_only_mode, ro_tip);
    icon_row.append(&icon_dd);
    icon_row.append(&apply_icon_btn);
    icon_row_box.append(&icon_row);

    let icon_preview_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    for icon_name in [
        "folder-symbolic",
        "user-home-symbolic",
        "utilities-terminal-symbolic",
        "preferences-system-symbolic",
    ] {
        let img = safe_icon(Some(icon_name), "emblem-system-symbolic");
        img.set_pixel_size(16);
        icon_preview_row.append(&img);
    }
    let icon_meta_lbl = gtk4::Label::new(Some("…"));
    icon_meta_lbl.add_css_class("nd-caption");
    icon_meta_lbl.add_css_class("nd-user-content");
    icon_meta_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&icon_meta_lbl, 64);
    icon_preview_row.append(&icon_meta_lbl);
    icon_row_box.append(&icon_preview_row);
    assets_list.append(&icon_row_box);

    // Row 2: XCursor Theme & Size
    let cursor_row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    cursor_row_box.add_css_class("nd-row");

    let (cursor_hdr, cursor_active_badge) =
        build_row_header(tr(loc, "鼠标指针主题与大小", "Cursor Theme & Size"));
    cursor_row_box.append(&cursor_hdr);

    let cursor_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    cursor_row.set_hexpand(true);
    let cursor_dd = make_searchable_dropdown();
    let apply_cursor_btn =
        build_primary_apply_button(tr(loc, "预览主题", "Review theme"), read_only_mode, ro_tip);
    cursor_row.append(&cursor_dd);
    cursor_row.append(&apply_cursor_btn);
    cursor_row_box.append(&cursor_row);

    let cursor_size_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cursor_size_lbl = gtk4::Label::new(Some(tr(loc, "尺寸", "Size")));
    cursor_size_lbl.add_css_class("nd-caption");
    cursor_size_row.append(&cursor_size_lbl);

    let size_pills: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for sz in CURSOR_SIZE_PRESETS {
        let btn = make_pill_button(&format!("{sz}px"), sz == 24);
        cursor_size_row.append(&btn);
        size_pills.borrow_mut().push((sz, btn));
    }
    let cursor_size_adj = gtk4::Adjustment::new(
        24.0,
        f64::from(CURSOR_SIZE_MIN_PX),
        f64::from(CURSOR_SIZE_MAX_PX),
        2.0,
        4.0,
        0.0,
    );
    let cursor_size_spin = gtk4::SpinButton::new(Some(&cursor_size_adj), 1.0, 0);
    cursor_size_spin.set_width_chars(3);
    cursor_size_spin.set_tooltip_text(Some(tr(
        loc,
        "选择指针大小（16 至 96 像素）。预览后可选择保存位置。",
        "Choose a size from 16 to 96 pixels, then review where to save it.",
    )));
    set_pointer(&cursor_size_spin);
    cursor_size_row.append(&cursor_size_spin);
    let apply_size_btn =
        build_primary_apply_button(tr(loc, "预览大小", "Review size"), read_only_mode, ro_tip);
    apply_size_btn.set_sensitive(!read_only_mode);
    cursor_size_row.append(&apply_size_btn);
    cursor_row_box.append(&cursor_size_row);
    assets_list.append(&cursor_row_box);

    body.append(&assets_list);

    AssetsWidgets {
        icon_dd,
        icon_meta_lbl,
        icon_active_badge,
        apply_icon_btn,
        cursor_dd,
        cursor_size_spin,
        cursor_active_badge,
        apply_cursor_btn,
        apply_size_btn,
        size_pills,
    }
}

fn build_row_header(title: &str) -> (gtk4::Box, gtk4::Label) {
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    let active_badge = gtk4::Label::new(Some("…"));
    active_badge.add_css_class("nd-badge");
    active_badge.add_css_class("nd-user-content");
    configure_ellipsize(&active_badge, 22);
    hdr.append(&title_lbl);
    hdr.append(&active_badge);
    (hdr, active_badge)
}

fn build_primary_apply_button(label: &str, read_only_mode: bool, ro_tip: &str) -> gtk4::Button {
    let btn = gtk4::Button::with_label(label);
    btn.add_css_class("nd-action-primary");
    btn.set_sensitive(false);
    set_pointer(&btn);
    if read_only_mode {
        btn.set_tooltip_text(Some(ro_tip));
    }
    btn
}
