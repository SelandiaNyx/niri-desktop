//! GTK widget hierarchy builder and stat tile helper for `snapper_coredump_ui`.
//!
//! - **What this file owns**: Constructing the `"storage-snapper-coredump"` section card,
//!   header buttons (respecting `read_only_mode`), 2-column summary tile grid, Snapper config
//!   selector, snapshot/diff lists, and collapsible `systemd-coredump` inspector shell.
//! - **Explicitly does NOT own**: Async data loading (`mod.rs`), row rendering
//!   (`snapper_list.rs`, `coredump_list.rs`), or signal wiring (`actions.rs`).
//! - **Safety & degradation boundaries**: Pure UI layout construction with zero blocking I/O.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    append_tile_to_grid, build_disclosure, build_list, build_section_card, build_tile_grid,
    make_pill_button,
};

/// Strong widget handles returned from [`build_card_layout`] for initial wiring.
pub(super) struct CardLayout {
    pub(super) card: gtk4::Box,
    pub(super) refresh_btn: gtk4::Button,
    pub(super) cleanup_btn: gtk4::Button,
    pub(super) vacuum_btn: gtk4::Button,
    pub(super) snap_val: gtk4::Label,
    pub(super) core_val: gtk4::Label,
    pub(super) cfg_row: gtk4::Box,
    pub(super) cfg_dropdown: gtk4::DropDown,
    pub(super) snap_list: gtk4::Box,
    pub(super) diff_header: gtk4::Label,
    pub(super) diff_list: gtk4::Box,
    pub(super) core_list: gtk4::Box,
}

fn make_stat_tile(title: &str, value: &str) -> (gtk4::Box, gtk4::Label) {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    tile.add_css_class("nd-tile");
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("nd-caption");
    t.set_xalign(0.0);
    t.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    let v = gtk4::Label::new(Some(value));
    v.add_css_class("nd-row-title");
    v.set_xalign(0.0);
    v.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    tile.append(&t);
    tile.append(&v);
    (tile, v)
}

/// Build the full widget tree for the `"storage-snapper-coredump"` card.
pub(super) fn build_card_layout(loc: UiLocale, read_only_mode: bool) -> CardLayout {
    let (card, actions, body) = build_section_card(
        tr(loc, "快照差异恢复与崩溃记录", "Snapshot Diff Restore & Crash Inspector"),
        Some(tr(
            loc,
            "对比 Btrfs Snapper 快照差异并安全恢复单文件，或审阅与清理 systemd-coredump 崩溃记录。",
            "Diff Btrfs Snapper snapshots for single-file restore and inspect or vacuum systemd-coredump records.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    let cleanup_btn = make_pill_button(tr(loc, "策略清理", "Run Cleanup"), false);
    cleanup_btn.set_sensitive(!read_only_mode);
    actions.append(&refresh_btn);
    actions.append(&cleanup_btn);

    let grid = build_tile_grid(2);
    let (snap_tile, snap_val) = make_stat_tile(
        tr(loc, "Snapper 快照状态", "Snapper Snapshots"),
        tr(loc, "检测中…", "Probing…"),
    );
    let (core_tile, core_val) = make_stat_tile(tr(loc, "coredump 崩溃转储", "Coredump Storage"), "—");
    append_tile_to_grid(&grid, &snap_tile, 150);
    append_tile_to_grid(&grid, &core_tile, 150);

    let cfg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cfg_lbl = gtk4::Label::new(Some(tr(loc, "快照配置：", "Config:")));
    cfg_lbl.add_css_class("nd-caption");
    let cfg_dropdown = gtk4::DropDown::from_strings(&[]);
    cfg_dropdown.set_visible(false);
    cfg_row.append(&cfg_lbl);
    cfg_row.append(&cfg_dropdown);
    cfg_row.set_visible(false);

    let snap_list = build_list();
    let diff_header = gtk4::Label::new(None);
    diff_header.add_css_class("nd-caption");
    diff_header.set_xalign(0.0);
    diff_header.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    diff_header.set_visible(false);
    let diff_list = build_list();
    diff_list.set_visible(false);

    let core_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    core_box.set_margin_top(6);
    let vacuum_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    vacuum_row.set_halign(gtk4::Align::End);
    let vacuum_btn = make_pill_button(tr(loc, "清空崩溃转储", "Vacuum Coredumps"), false);
    vacuum_btn.set_sensitive(!read_only_mode);
    vacuum_row.append(&vacuum_btn);
    let core_list = build_list();
    core_box.append(&vacuum_row);
    core_box.append(&core_list);
    let core_disc = build_disclosure(
        tr(loc, "systemd-coredump 崩溃记录", "systemd-coredump Crash Inspector"),
        None,
        false,
        &core_box,
    );

    body.append(&grid);
    body.append(&cfg_row);
    body.append(&snap_list);
    body.append(&diff_header);
    body.append(&diff_list);
    body.append(&core_disc);

    CardLayout {
        card,
        refresh_btn,
        cleanup_btn,
        vacuum_btn,
        snap_val,
        core_val,
        cfg_row,
        cfg_dropdown,
        snap_list,
        diff_header,
        diff_list,
        core_list,
    }
}
