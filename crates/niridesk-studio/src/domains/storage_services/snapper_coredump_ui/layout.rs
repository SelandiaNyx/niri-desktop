//! Static card layout for snapshot recovery and optional crash inspection.
//! Loading is explicit. Nothing here reads a file, connects to a bus or starts
//! the snapshot service. Writing is initially unavailable in both sections.
use crate::domains::{
    append_tile_to_grid, build_disclosure, build_list, build_section_card, build_tile_grid,
    make_pill_button,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) struct CardLayout {
    pub card: gtk4::Box,
    pub refresh: gtk4::Button,
    pub undo: gtk4::Button,
    pub snap_val: gtk4::Label,
    pub cfg_row: gtk4::Box,
    pub cfg_scope: gtk4::Label,
    pub dropdown: gtk4::DropDown,
    pub snap_status: gtk4::Label,
    pub snapshots: gtk4::Box,
    pub diff_header: gtk4::Label,
    pub diffs: gtk4::Box,
    pub core_val: gtk4::Label,
    pub load_cores: gtk4::Button,
    pub core_status: gtk4::Label,
    pub cores: gtk4::Box,
}

pub(in crate::domains::storage_services) fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(52)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn make_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = caption(title);
    let v = gtk4::Label::new(Some(value));
    v.set_css_classes(&["nd-row-title", "nd-user-content"]);
    v.set_xalign(0.);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    (tile, v)
}

pub(super) fn build_card_layout(loc: UiLocale, read_only: bool) -> CardLayout {
    let (card, actions, body) = build_section_card(
        tr(loc, "快照恢复与崩溃记录", "Snapshots and crash records"),
        Some(tr(
            loc,
            "比较历史快照，恢复受管配置，或检查当前账户的崩溃转储。",
            "Compare snapshots, recover managed settings and inspect crash dumps for this account.",
        )),
    );
    let refresh = make_pill_button(tr(loc, "读取快照", "Load snapshots"), false);
    let undo = make_pill_button(tr(loc, "撤销恢复", "Undo restore"), false);
    undo.set_sensitive(false);
    undo.set_visible(false);
    actions.append(&refresh);
    let grid = build_tile_grid(2);
    let idle = tr(loc, "未读取", "Not loaded");
    let (snap_tile, snap_val) = make_stat_tile(tr(loc, "历史快照", "Snapshots"), idle);
    let (core_tile, core_val) = make_stat_tile(tr(loc, "我的崩溃转储", "My crash dumps"), idle);
    append_tile_to_grid(&grid, &snap_tile, 150);
    append_tile_to_grid(&grid, &core_tile, 150);
    body.append(&grid);
    let cfg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cfg_lbl = caption(tr(loc, "快照配置", "Configuration"));
    let dropdown = gtk4::DropDown::from_strings(&[]);
    dropdown.add_css_class("nd-user-content");
    dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        cfg_lbl.upcast_ref()
    ])]);
    cfg_row.append(&cfg_lbl);
    cfg_row.append(&dropdown);
    cfg_row.set_visible(false);
    body.append(&cfg_row);
    let cfg_scope = caption("");
    cfg_scope.add_css_class("nd-user-content");
    cfg_scope.set_selectable(true);
    cfg_scope.set_visible(false);
    body.append(&cfg_scope);
    let snap_status = caption(super::idle_message(loc));
    body.append(&snap_status);
    undo.set_halign(gtk4::Align::Start);
    body.append(&undo);
    let snapshots = build_list();
    let diff_header = caption("");
    let diffs = build_list();
    body.append(&snapshots);
    body.append(&diff_header);
    body.append(&diffs);
    for list in [&snapshots, &diffs] {
        list.set_visible(false);
    }
    diff_header.set_visible(false);
    let core_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let load_cores = make_pill_button(tr(loc, "读取转储", "Load crash dumps"), false);
    let core_status = caption(tr(
        loc,
        "只检查当前账户可读的外部文件属性，不读取内存内容。",
        "Only readable external file metadata for this account is checked. Memory contents stay private.",
    ));
    let cores = build_list();
    cores.set_visible(false);
    load_cores.set_halign(gtk4::Align::Start);
    core_box.append(&core_status);
    core_box.append(&load_cores);
    core_box.append(&cores);
    body.append(&build_disclosure(
        tr(loc, "崩溃记录", "Crash records"),
        None,
        false,
        &core_box,
    ));
    if read_only {
        body.append(&caption(tr(loc, "只读预览", "Read-only preview")));
    }
    CardLayout {
        card,
        refresh,
        undo,
        snap_val,
        cfg_row,
        cfg_scope,
        dropdown,
        snap_status,
        snapshots,
        diff_header,
        diffs,
        core_val,
        load_cores,
        core_status,
        cores,
    }
}
