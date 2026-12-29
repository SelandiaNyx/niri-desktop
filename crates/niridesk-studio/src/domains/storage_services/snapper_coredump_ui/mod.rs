//! The single storage-snapper-coredump card keeps snapshot and crash data
//! independent. Both are loaded explicitly. A failure or policy restriction
//! in one section leaves the other usable. The parent storage domain owns
//! registration and search navigation. No privileged work runs on GTK.

mod actions;
mod coredump_list;
mod layout;
mod pager;
mod sanitize;
mod snapper_list;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod widget_tests;

pub(super) use actions::error_text as snapshot_error;
pub(super) use layout::caption;
pub(super) use pager::populate;
use std::cell::Cell;
pub(super) fn config_choice(index: usize, name: &str) -> String {
    format!(
        "{} · {}",
        index + 1,
        sanitize::sanitize_display_text(name, 22)
    )
}

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

#[derive(Default)]
pub(super) struct Gate {
    busy: Cell<bool>,
    epoch: Cell<u64>,
}

impl Gate {
    pub(super) fn start(&self) -> Option<u64> {
        if self.busy.replace(true) {
            return None;
        }
        let current = self.epoch.get().wrapping_add(1);
        self.epoch.set(current);
        Some(current)
    }
    pub(super) fn current(&self, id: u64) -> bool {
        self.busy.get() && self.epoch.get() == id
    }
    pub(super) fn finish(&self, id: u64) -> bool {
        if !self.current(id) {
            return false;
        }
        self.busy.set(false);
        true
    }
}

fn status(label: &gtk4::glib::WeakRef<gtk4::Label>, text: &str, error: bool) {
    if let Some(l) = label.upgrade() {
        l.set_text(text);
        if error {
            l.add_css_class("error");
        } else {
            l.remove_css_class("error");
        }
    }
}

pub(in crate::domains::storage_services) fn build_snapper_coredump_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ui = layout::build_card_layout(loc, runtime.read_only_mode);
    snapper_list::wire(&ui, runtime, coord, loc);
    coredump_list::wire(&ui, runtime, coord, loc);
    ui.card
}

fn idle_message(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "按需读取快照，可能启动快照服务。策略清理无法预先核对删除范围，已停用。",
        "Loading snapshots may start the snapshot service. Policy cleanup is unavailable because its deletion list cannot be verified in advance.",
    )
}
