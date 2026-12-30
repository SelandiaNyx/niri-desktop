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
use niridesk_sys::{OpenFdBreakdown, ProcessFdAccess, ProcessIoAccess, ProcessResourceInspection};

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

impl ResourceTargets {
    pub(super) fn clear(&self) {
        set_badge_state(&self.sock_badge, BadgeKind::Neutral, "—");
        for label in [&self.disk_io_val, &self.char_io_val] {
            label.set_text("—");
        }
        for label in [&self.dev_paths_lbl, &self.io_fd_note_lbl] {
            label.set_text("");
            label.set_tooltip_text(None);
            label.set_visible(false);
        }
        while let Some(child) = self.fd_flow.first_child() {
            self.fd_flow.remove(&child);
        }
        clear_box_children(&self.sock_list_box);
    }
}

pub(super) fn apply_process_resources(
    targets: &ResourceTargets,
    resources: &ProcessResourceInspection,
    loc: UiLocale,
) {
    targets.clear();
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

    match &resources.fds {
        ProcessFdAccess::Available(breakdown) => {
            apply_fd_breakdown(targets, breakdown, &resources.io, loc);
        }
        ProcessFdAccess::PermissionDenied => {
            set_badge_state(
                &targets.io_fd_badge,
                BadgeKind::Neutral,
                tr(loc, "权限受限", "Restricted"),
            );
            targets.dev_paths_lbl.set_visible(false);
            targets.io_fd_note_lbl.set_text(tr(
                loc,
                "当前权限无法查看此进程已打开的文件。",
                "Your account cannot inspect open files for this process.",
            ));
            targets.io_fd_note_lbl.set_visible(true);

            socket_note(
                &targets.sock_list_box,
                tr(
                    loc,
                    "当前权限无法查看此进程的网络连接。",
                    "Your account cannot inspect network connections for this process.",
                ),
            );
        }
        ProcessFdAccess::NotFound => {
            set_badge_state(
                &targets.io_fd_badge,
                BadgeKind::Neutral,
                tr(loc, "文件清单不可用", "File list unavailable"),
            );
            targets.dev_paths_lbl.set_visible(false);
            targets.io_fd_note_lbl.set_visible(false);
            socket_note(
                &targets.sock_list_box,
                tr(
                    loc,
                    "无法确认此进程的网络端点。",
                    "Network endpoints could not be verified.",
                ),
            );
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
    let tone = if breakdown.truncated {
        BadgeKind::Warn
    } else {
        BadgeKind::Ok
    };
    set_badge_state(&targets.io_fd_badge, tone, &badge_txt);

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

    let mut notes = Vec::new();
    match io {
        ProcessIoAccess::PermissionDenied => notes.push(tr(
            loc,
            "当前权限无法查看磁盘读写计数。",
            "Your account cannot read disk I/O counters.",
        )),
        ProcessIoAccess::NotFound => {
            notes.push(tr(loc, "读写计数不可用。", "I/O counters are unavailable."))
        }
        ProcessIoAccess::Available(_) => (),
    }
    if breakdown.truncated {
        notes.push(tr(
            loc,
            "只统计了部分打开的文件。以下端点也可能不完整。",
            "Only some open files were inspected. The endpoint list may be incomplete.",
        ));
    }
    targets.io_fd_note_lbl.set_text(&notes.join(" "));
    targets.io_fd_note_lbl.set_visible(!notes.is_empty());
    render_socket_list(targets, breakdown, loc);
}

fn socket_note(list: &gtk4::Box, text: &str) {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_halign(gtk4::Align::Start);
    label.set_xalign(0.0);
    label.set_wrap(true);
    list.append(&label);
}

fn render_socket_list(targets: &ResourceTargets, breakdown: &OpenFdBreakdown, loc: UiLocale) {
    let sock_list_box = &targets.sock_list_box;
    // Duplicated descriptors can point at a single socket. Count unresolved
    // handles independently from the distinct endpoints shown below.
    let matched = breakdown
        .entries
        .iter()
        .filter(|fd| fd.socket.is_some())
        .count();
    let unresolved = breakdown.sockets.saturating_sub(matched);
    let partial = breakdown.truncated || unresolved > 0;
    let count = breakdown.resolved_sockets.len();
    if partial {
        let badge = if count > 0 {
            format!("{count}+")
        } else {
            "—".to_owned()
        };
        set_badge_state(&targets.sock_badge, BadgeKind::Warn, &badge);
        if unresolved > 0 {
            socket_note(
                sock_list_box,
                &format_empty_sockets_message(unresolved, loc),
            );
        } else if count == 0 {
            socket_note(
                sock_list_box,
                tr(
                    loc,
                    "检查不完整，暂时无法确认网络端点。",
                    "The partial scan could not confirm any network endpoints.",
                ),
            );
        }
    } else {
        set_badge_state(&targets.sock_badge, BadgeKind::Neutral, &count.to_string());
        if count == 0 {
            socket_note(sock_list_box, &format_empty_sockets_message(0, loc));
        }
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
