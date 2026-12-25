//! GTK widget population for per-process Disk I/O, Open FD breakdown, device paths,
//! and active TCP/UDP socket rows inside the Task Manager manage popover.
//!
//! - **Owns**: `ResourceTargets` and `apply_process_resources`, clearing and repopulating
//!   FD pill flows and socket lists from `ProcessResourceInspection`.
//! - **Does NOT own**: Async `/proc/<pid>` fetching (`loader`) or pure string formatting
//!   (`formatters`).
//! - **Safety**: Degrades cleanly on `PermissionDenied` / `NotFound` without surfacing errors,
//!   marks dynamic endpoint labels with `.nd-user-content`, and keeps FlowBox children non-focusable.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    OpenFdBreakdown, ProcessFdAccess, ProcessIoAccess, ProcessResourceInspection,
};

use super::formatters::{
    format_device_paths_preview, format_empty_sockets_message, format_fd_breakdown_pills,
    format_fd_count_badge, format_socket_endpoint, format_socket_state_badge,
};
use crate::domains::{BadgeKind, clear_box_children, configure_ellipsize, set_badge_state};
use crate::i18n_helpers::format_bytes_compact;

pub(super) struct ResourceTargets {
    pub(super) io_fd_badge: gtk4::Label,
    pub(super) disk_io_val: gtk4::Label,
    pub(super) char_io_val: gtk4::Label,
    pub(super) fd_flow: gtk4::FlowBox,
    pub(super) dev_paths_lbl: gtk4::Label,
    pub(super) io_fd_note_lbl: gtk4::Label,
    pub(super) sock_badge: gtk4::Label,
    pub(super) sock_list_box: gtk4::Box,
}

pub(super) fn apply_process_resources(
    targets: &ResourceTargets,
    resources: &ProcessResourceInspection,
    loc: UiLocale,
) {
    match &resources.io {
        ProcessIoAccess::Available(io) => {
            targets.disk_io_val.set_text(&format!(
                "{} / {}",
                format_bytes_compact(io.read_bytes),
                format_bytes_compact(io.write_bytes)
            ));
            targets.char_io_val.set_text(&format!(
                "{} / {}",
                format_bytes_compact(io.rchar),
                format_bytes_compact(io.wchar)
            ));
        }
        ProcessIoAccess::PermissionDenied => {
            targets
                .disk_io_val
                .set_text(tr(loc, "权限受限", "Restricted"));
            targets
                .char_io_val
                .set_text(tr(loc, "权限受限", "Restricted"));
        }
        ProcessIoAccess::NotFound => {
            targets.disk_io_val.set_text("—");
            targets.char_io_val.set_text("—");
        }
    }

    while let Some(child) = targets.fd_flow.first_child() {
        targets.fd_flow.remove(&child);
    }
    clear_box_children(&targets.sock_list_box);

    match &resources.fds {
        ProcessFdAccess::Available(breakdown) => {
            apply_fd_breakdown(targets, breakdown, &resources.io, loc);
        }
        ProcessFdAccess::PermissionDenied => {
            set_badge_state(
                &targets.io_fd_badge,
                BadgeKind::Neutral,
                tr(loc, "权限边界", "Restricted"),
            );
            targets.dev_paths_lbl.set_visible(false);
            targets.io_fd_note_lbl.set_text(tr(
                loc,
                "系统特权进程（非当前用户所有）：内核限制未提权读取磁盘读写计数与 FD 句柄，已安全降级。",
                "Privileged process: kernel denies unprivileged access to /proc/<pid>/io and fd (graceful read-only boundary).",
            ));
            targets.io_fd_note_lbl.set_visible(true);

            targets.sock_badge.set_text("—");
            let perm_lbl = gtk4::Label::new(Some(tr(
                loc,
                "需对应用户或管理员权限才可枚举该进程套接字句柄。",
                "Owner or elevated privileges required to enumerate sockets for this process.",
            )));
            perm_lbl.add_css_class("nd-caption");
            perm_lbl.set_halign(gtk4::Align::Start);
            perm_lbl.set_xalign(0.0);
            perm_lbl.set_wrap(true);
            targets.sock_list_box.append(&perm_lbl);
        }
        ProcessFdAccess::NotFound => {
            set_badge_state(
                &targets.io_fd_badge,
                BadgeKind::Neutral,
                tr(loc, "不可用", "Unavailable"),
            );
            targets.dev_paths_lbl.set_visible(false);
            targets.io_fd_note_lbl.set_visible(false);
            targets.sock_badge.set_text("0");
        }
    }
}

fn apply_fd_breakdown(
    targets: &ResourceTargets,
    breakdown: &OpenFdBreakdown,
    io: &ProcessIoAccess,
    loc: UiLocale,
) {
    let badge_txt = format_fd_count_badge(breakdown.scanned_total, breakdown.truncated, loc);
    set_badge_state(&targets.io_fd_badge, BadgeKind::Ok, &badge_txt);

    for pill_txt in format_fd_breakdown_pills(breakdown, loc) {
        let p = gtk4::Label::new(Some(&pill_txt));
        p.add_css_class("nd-badge");
        p.add_css_class("nd-tabular");
        targets.fd_flow.insert(&p, -1);
        if let Some(child) = targets.fd_flow.last_child() {
            child.set_focusable(false);
        }
    }

    match format_device_paths_preview(&breakdown.device_paths) {
        Some((preview, tooltip)) => {
            targets.dev_paths_lbl.set_text(&preview);
            targets.dev_paths_lbl.set_tooltip_text(Some(&tooltip));
            targets.dev_paths_lbl.set_visible(true);
        }
        None => targets.dev_paths_lbl.set_visible(false),
    }

    if matches!(io, ProcessIoAccess::PermissionDenied) {
        targets.io_fd_note_lbl.set_text(tr(
            loc,
            "系统特权进程限制读取精确磁盘字节计数。",
            "Privilege boundary restricts exact disk byte counters.",
        ));
        targets.io_fd_note_lbl.set_visible(true);
    } else {
        targets.io_fd_note_lbl.set_visible(false);
    }

    render_socket_list(&targets.sock_list_box, breakdown, loc);
    targets
        .sock_badge
        .set_text(&breakdown.resolved_sockets.len().to_string());
}

fn render_socket_list(sock_list_box: &gtk4::Box, breakdown: &OpenFdBreakdown, loc: UiLocale) {
    if breakdown.resolved_sockets.is_empty() {
        let empty_txt = format_empty_sockets_message(breakdown.sockets, loc);
        let empty_lbl = gtk4::Label::new(Some(&empty_txt));
        empty_lbl.add_css_class("nd-caption");
        empty_lbl.set_halign(gtk4::Align::Start);
        sock_list_box.append(&empty_lbl);
        return;
    }

    for sock in &breakdown.resolved_sockets {
        let srow = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let proto_b = gtk4::Label::new(Some(sock.protocol.as_badge()));
        proto_b.add_css_class("nd-badge");
        proto_b.add_css_class("nd-tabular");

        let (st_txt, st_kind) = format_socket_state_badge(sock.state, loc);
        let state_b = gtk4::Label::new(Some(st_txt));
        set_badge_state(&state_b, st_kind, st_txt);

        let endpoint_txt = format_socket_endpoint(sock);
        let ep_lbl = gtk4::Label::new(Some(&endpoint_txt));
        ep_lbl.add_css_class("nd-caption");
        ep_lbl.add_css_class("nd-tabular");
        ep_lbl.add_css_class("nd-user-content");
        ep_lbl.set_halign(gtk4::Align::Start);
        ep_lbl.set_hexpand(true);
        configure_ellipsize(&ep_lbl, 40);
        ep_lbl.set_tooltip_text(Some(&endpoint_txt));

        srow.append(&proto_b);
        srow.append(&state_b);
        srow.append(&ep_lbl);
        sock_list_box.append(&srow);
    }
}
