//! The original card, summary tiles and compact rows. A menu from disk
//! and its selection are explicitly distinct from the active loader.
//! Only the backend's proven boot entries get a change button.

use super::super::{bootloader_label, resolve_default_kernel_display};
use super::messages;
use crate::domains::{
    BadgeKind, build_list, build_list_row, build_section_card, clear_box_children,
    configure_ellipsize, sanitize::sanitize_single_line, set_badge_state, set_pointer,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootIssue, BootKernelStatus, GrubSelection};
use std::rc::Rc;

pub(super) struct Layout {
    pub(super) refresh: gtk4::Button,
    pub(super) undo: gtk4::Button,
    badge: gtk4::Label,
    tiles: [gtk4::Label; 3],
    selection_caption: gtk4::Label,
    list: gtk4::Box,
    note: gtk4::Label,
    feedback: gtk4::Label,
}

pub(super) fn button(label: &str) -> gtk4::Button {
    let button = gtk4::Button::with_label(label);
    button.add_css_class("nd-pill-btn");
    button.set_valign(gtk4::Align::Center);
    set_pointer(&button);
    button
}

fn description() -> gtk4::Label {
    let label = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(1)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn tile(grid: &gtk4::Grid, column: i32, title: &str) -> (gtk4::Label, gtk4::Label) {
    let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    cell.add_css_class("nd-tile");
    let caption = gtk4::Label::new(Some(title));
    caption.add_css_class("nd-caption");
    caption.set_xalign(0.);
    let value = gtk4::Label::new(Some("…"));
    value.set_xalign(0.);
    value.add_css_class("nd-metric-sm");
    value.add_css_class("nd-user-content");
    for label in [&caption, &value] {
        configure_ellipsize(label, 30);
        label.set_width_chars(1);
        cell.append(label);
    }
    grid.attach(&cell, column, 0, 1, 1);
    (caption, value)
}

pub(super) fn build(loc: UiLocale) -> (gtk4::Box, Layout) {
    let (card, actions, body) = build_section_card(
        tr(loc, "内核与开机引导项", "Bootloader & Installed Kernels"),
        Some(tr(
            loc,
            "核对启动菜单与运行内核。确认可以撤销后，才可更改默认启动项。",
            "Inspect boot entries and the running kernel. Changes require a verified way to restore the previous default.",
        )),
    );
    let badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    badge.add_css_class("nd-badge");
    let refresh = button(tr(loc, "刷新", "Refresh"));
    actions.append(&badge);
    actions.append(&refresh);

    let grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    let (_, loader) = tile(&grid, 0, tr(loc, "引导加载器", "Bootloader"));
    let (_, running) = tile(&grid, 1, tr(loc, "运行内核", "Running kernel"));
    let (selection_caption, selected) = tile(&grid, 2, tr(loc, "默认启动项", "Default entry"));
    body.append(&grid);

    let note = description();
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    note.set_hexpand(true);
    let undo = button(tr(loc, "撤销更改", "Undo"));
    undo.set_visible(false);
    footer.append(&note);
    footer.append(&undo);
    body.append(&footer);
    let feedback = description();
    body.append(&feedback);
    let list = build_list();
    body.append(&list);
    (
        card,
        Layout {
            refresh,
            undo,
            badge,
            tiles: [loader, running, selected],
            selection_caption,
            list,
            note,
            feedback,
        },
    )
}

fn selected_caption(loc: UiLocale, issue: Option<BootIssue>, compact: bool) -> &'static str {
    match issue {
        Some(BootIssue::Grub(GrubSelection::OneShot)) => tr(loc, "仅下次", "One-time"),
        Some(BootIssue::Grub(_)) => tr(loc, "菜单选择", "Menu choice"),
        _ if compact => tr(loc, "默认", "Default"),
        _ => tr(loc, "默认启动项", "Default entry"),
    }
}

impl Layout {
    pub(super) fn pending(&self, busy: bool) {
        for button in [&self.refresh, &self.undo] {
            button.set_sensitive(!busy);
        }
        self.list.set_sensitive(!busy);
    }

    pub(super) fn notice(&self, message: &str, warn: bool) {
        // A blocked action can also be the standing read-only reason.
        // Show that sentence once and keep the failure styling.
        self.note
            .set_visible(!self.note.text().is_empty() && self.note.text() != message);
        self.feedback.set_text(message);
        self.feedback.set_visible(!message.is_empty());
        if warn {
            self.feedback.add_css_class("error");
        } else {
            self.feedback.remove_css_class("error");
        }
    }

    pub(super) fn failed(&self, loc: UiLocale) {
        set_badge_state(
            &self.badge,
            BadgeKind::Warn,
            tr(loc, "读取失败", "Unavailable"),
        );
        for tile in &self.tiles {
            tile.set_text("—");
            tile.set_tooltip_text(None);
        }
        self.note.set_text("");
        self.undo.set_visible(false);
        clear_box_children(&self.list);
    }

    pub(super) fn render(
        &self,
        loc: UiLocale,
        status: &BootKernelStatus,
        issue: Option<BootIssue>,
        locked: bool,
        undo: bool,
        on_review: Rc<dyn Fn(String)>,
    ) {
        let enabled = issue.is_none() && !locked;
        if enabled {
            set_badge_state(&self.badge, BadgeKind::Ok, tr(loc, "可更改", "Ready"));
        } else {
            set_badge_state(
                &self.badge,
                BadgeKind::Neutral,
                tr(loc, "只读", "Read-only"),
            );
        }
        self.note.set_text(messages::guidance(loc, issue, locked));
        self.undo.set_visible(enabled && undo);
        self.selection_caption
            .set_text(selected_caption(loc, issue, false));
        let selected = if status.installed_kernels.iter().any(|e| e.is_default) {
            resolve_default_kernel_display(status, loc)
        } else {
            tr(loc, "未确认", "Unconfirmed").to_owned()
        };
        let values = [
            bootloader_label(status.bootloader, loc).to_owned(),
            sanitize_single_line(&status.running_kernel, 160),
            selected,
        ];
        for (tile, value) in self.tiles.iter().zip(values) {
            let text = if value.is_empty() {
                tr(loc, "未知", "Unknown")
            } else {
                &value
            };
            tile.set_text(text);
            tile.set_tooltip_text(Some(text));
        }
        clear_box_children(&self.list);
        if status.installed_kernels.is_empty() {
            let empty = description();
            empty.set_text(tr(
                loc,
                "没有可读的启动项或内核。",
                "No readable boot entries or kernels were found.",
            ));
            self.list.append(&empty);
        }
        for entry in &status.installed_kernels {
            let id = sanitize_single_line(&entry.id, 1024);
            let title = sanitize_single_line(&entry.display_name, 512);
            let path = sanitize_single_line(&entry.vmlinuz_path.to_string_lossy(), 1024);
            let detail = if path.is_empty() {
                id
            } else {
                format!("{id} · {path}")
            };
            let row = build_list_row(None, &title, Some(&detail), false);
            row.root.add_css_class("compact");
            row.title.add_css_class("nd-user-content");
            if let Some(label) = row.subtitle {
                label.add_css_class("nd-user-content");
            }
            if entry.is_running {
                let badge = gtk4::Label::new(None);
                set_badge_state(&badge, BadgeKind::Ok, tr(loc, "本次启动", "Current"));
                row.trailing.append(&badge);
            }
            if entry.is_default {
                let badge = gtk4::Label::new(None);
                set_badge_state(
                    &badge,
                    BadgeKind::Accent,
                    selected_caption(loc, issue, true),
                );
                row.trailing.append(&badge);
            } else if enabled {
                let switch = button(tr(loc, "设为默认", "Set default"));
                let review = Rc::clone(&on_review);
                let id = entry.id.clone();
                switch.connect_clicked(move |_| review(id.clone()));
                row.trailing.append(&switch);
            }
            self.list.append(&row.root);
        }
    }
}
