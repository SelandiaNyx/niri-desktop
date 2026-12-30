//! Storage card for local mounts and removable filesystems. Default
//! reads are passive. Explicit requests own a single reviewed row and
//! cannot outlive the current refresh, preview mode or their parent.

mod grouping;
mod partitions_view;
mod removable_view;
mod review;
#[cfg(test)]
mod tests;

use crate::domains::storage_services::{RefreshSlot, RefreshWeakSlot};
use crate::domains::{DomainCoordinator, build_section_card, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{StorageOverview, probe_storage_overview};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[cfg(test)]
pub(super) use grouping::count_unique_filesystems;
pub(in crate::domains::storage_services) use grouping::{
    MAX_ERROR_DISPLAY_CHARS, sanitize_display_text,
};

pub(in crate::domains::storage_services) fn mount_summary(
    old: &str,
    view: &StorageOverview,
    loc: UiLocale,
) -> String {
    if view.mounts_available {
        grouping::format_hero_badge(old, &view.mounts, loc)
    } else {
        tr(loc, "挂载信息不完整", "Mount list incomplete").to_owned()
    }
}

#[derive(Clone)]
struct Context {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    status: glib::WeakRef<gtk4::Label>,
    refresh: RefreshWeakSlot,
    button: glib::WeakRef<gtk4::Button>,
    generation: Rc<Cell<u64>>,
    ticket: u64,
    busy: Rc<Cell<bool>>,
}

impl Context {
    fn current(&self) -> bool {
        self.ticket == self.generation.get() && self.status.upgrade().is_some()
    }
    fn show(&self, note: &str) {
        if self.current()
            && let Some(status) = self.status.upgrade()
        {
            status.set_text(note);
        }
    }

    fn populate(&self, mounts: &gtk4::Box, media: &gtk4::Box, view: &StorageOverview) {
        partitions_view::populate_mounts_section(mounts, view, self);
        removable_view::populate(media, view, self);
    }
}

fn frame(loc: UiLocale) -> (gtk4::Box, gtk4::Box, gtk4::Box) {
    build_section_card(
        tr(
            loc,
            "本地分区与移动存储",
            "Local filesystems and removable drives",
        ),
        Some(tr(
            loc,
            "刷新仅更新列表。读取用量或检查移动设备前会单独确认，磁盘温度在健康检查中按需读取。",
            "Refresh only updates this list. Usage and removable media checks need confirmation. Use drive health to read temperatures.",
        )),
    )
}

pub(in crate::domains::storage_services) fn build_mounts_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = frame(loc);
    let refresh = gtk4::Button::with_label(tr(loc, "刷新列表", "Refresh list"));
    refresh.add_css_class("nd-pill-btn");
    set_pointer(&refresh);
    actions.append(&refresh);
    let mounts = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let media = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let status = gtk4::Label::new(Some(tr(
        loc,
        "系统和启动挂载项受保护。卸载一个分区后，同一磁盘上的其他分区可能仍在使用。",
        "System and boot mounts are protected. Other partitions can remain in use after unmounting one filesystem.",
    )));
    status.add_css_class("nd-caption");
    status.set_xalign(0.0);
    status.set_wrap(true);
    body.append(&mounts);
    body.append(&media);
    body.append(&status);

    let slot: RefreshSlot = Rc::new(RefCell::new(None));
    let ctx = Context {
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        status: status.downgrade(),
        refresh: Rc::downgrade(&slot),
        button: refresh.downgrade(),
        generation: Rc::new(Cell::new(0)),
        ticket: 0,
        busy: Rc::new(Cell::new(false)),
    };
    ctx.populate(&mounts, &media, &initial.storage_overview);
    let update: Rc<dyn Fn()> = {
        let mounts = mounts.downgrade();
        let media = media.downgrade();
        let badge = hero_badge.downgrade();
        Rc::new(move || {
            if ctx.busy.get() {
                return;
            }
            let Some(btn) = ctx.button.upgrade() else {
                return;
            };
            btn.set_sensitive(false);
            let mut next = ctx.clone();
            next.ticket = next.generation.get().saturating_add(1);
            next.generation.set(next.ticket);
            let (mounts, media, badge) = (mounts.clone(), media.clone(), badge.clone());
            ctx.coord
                .spawn_scoped(&ctx.rt, probe_storage_overview(), move |view| {
                    if !next.current() {
                        return;
                    }
                    if let Some(button) = next.button.upgrade() {
                        button.set_sensitive(true);
                    }
                    if let Some(label) = badge.upgrade() {
                        label.set_text(&mount_summary(&label.text(), &view, loc));
                    }
                    if let (Some(mounts), Some(media)) = (mounts.upgrade(), media.upgrade()) {
                        next.populate(&mounts, &media, &view);
                    }
                });
        })
    };
    *slot.borrow_mut() = Some(Rc::clone(&update));
    card.connect_destroy(move |_| {
        *slot.borrow_mut() = None;
    });
    refresh.connect_clicked(move |_| update());
    card
}
