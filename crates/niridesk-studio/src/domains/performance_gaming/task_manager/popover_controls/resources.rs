//! Resource widgets for the selected process. The detail loader updates them
//! after checking the process identity. Building these labels does no probing
//! and retains neither a process sample nor its command arguments.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::popover_inspect::make_detail_kv_labels;
use crate::domains::{BadgeKind, set_badge_state};

pub(super) struct ResourceWidgets {
    pub io_fd_badge: gtk4::Label,
    pub disk_io_val: gtk4::Label,
    pub char_io_val: gtk4::Label,
    pub fd_flow: gtk4::FlowBox,
    pub dev_paths_lbl: gtk4::Label,
    pub io_fd_note_lbl: gtk4::Label,
    pub sock_count_badge: gtk4::Label,
    pub sock_list_box: gtk4::Box,
}

pub(super) fn append(pop_list: &gtk4::Box, loc: UiLocale) -> ResourceWidgets {
    // Per-Process Disk I/O & Open FD Breakdown row
    let io_fd_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    io_fd_card.add_css_class("nd-row");

    let io_fd_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let io_fd_title = gtk4::Label::new(Some(tr(
        loc,
        "磁盘读写与打开的文件",
        "Disk I/O and Open Files",
    )));
    io_fd_title.add_css_class("nd-row-title");
    io_fd_title.set_halign(gtk4::Align::Start);
    io_fd_title.set_hexpand(true);

    let io_fd_badge = gtk4::Label::new(None);
    set_badge_state(
        &io_fd_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
    io_fd_badge.add_css_class("nd-tabular");
    io_fd_head.append(&io_fd_title);
    io_fd_head.append(&io_fd_badge);
    io_fd_card.append(&io_fd_head);

    let io_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(4)
        .hexpand(true)
        .build();
    let (disk_io_k, disk_io_val) =
        make_detail_kv_labels(tr(loc, "磁盘读 / 写", "Disk Read / Write"), true, false);
    let (char_io_k, char_io_val) =
        make_detail_kv_labels(tr(loc, "程序读 / 写", "App Read / Write"), true, false);
    io_grid.attach(&disk_io_k, 0, 0, 1, 1);
    io_grid.attach(&disk_io_val, 1, 0, 1, 1);
    io_grid.attach(&char_io_k, 2, 0, 1, 1);
    io_grid.attach(&char_io_val, 3, 0, 1, 1);
    io_fd_card.append(&io_grid);

    let fd_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(4)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    io_fd_card.append(&fd_flow);

    let dev_paths_lbl = gtk4::Label::new(None);
    dev_paths_lbl.add_css_class("nd-caption");
    dev_paths_lbl.add_css_class("nd-user-content");
    dev_paths_lbl.set_halign(gtk4::Align::Start);
    dev_paths_lbl.set_xalign(0.0);
    dev_paths_lbl.set_wrap(true);
    dev_paths_lbl.set_visible(false);
    io_fd_card.append(&dev_paths_lbl);

    let io_fd_note_lbl = gtk4::Label::new(None);
    io_fd_note_lbl.add_css_class("nd-caption");
    io_fd_note_lbl.set_halign(gtk4::Align::Start);
    io_fd_note_lbl.set_xalign(0.0);
    io_fd_note_lbl.set_wrap(true);
    io_fd_note_lbl.set_visible(false);
    io_fd_card.append(&io_fd_note_lbl);
    pop_list.append(&io_fd_card);

    // Matched sockets include listeners and bound ports, not only live connections.
    let sockets_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    sockets_card.add_css_class("nd-row");

    let sock_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sock_title = gtk4::Label::new(Some(tr(loc, "TCP / UDP 网络端点", "TCP / UDP Endpoints")));
    sock_title.add_css_class("nd-row-title");
    sock_title.set_halign(gtk4::Align::Start);
    sock_title.set_hexpand(true);

    let sock_count_badge = gtk4::Label::new(Some("—"));
    sock_count_badge.add_css_class("nd-badge");
    sock_count_badge.add_css_class("nd-tabular");
    sock_head.append(&sock_title);
    sock_head.append(&sock_count_badge);
    sockets_card.append(&sock_head);

    let sock_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let sock_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(150)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&sock_list_box)
        .build();
    sockets_card.append(&sock_scroller);
    pop_list.append(&sockets_card);

    ResourceWidgets {
        io_fd_badge,
        disk_io_val,
        char_io_val,
        fd_flow,
        dev_paths_lbl,
        io_fd_note_lbl,
        sock_count_badge,
        sock_list_box,
    }
}
