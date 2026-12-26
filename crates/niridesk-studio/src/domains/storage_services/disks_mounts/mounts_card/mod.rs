//! `"storage-mounts"` card facade: filesystem mountpoint capacity meters, NVMe hwmon thermal
//! pills, and UDisks2 removable drive mount / safe-eject controls.
//!
//! Submodules:
//! - `grouping`: backing-device mount grouping and pure badge/subtitle/label formatters.
//! - `partitions_view`: NVMe thermal pill bar, capacity meters, and subvolume disclosure chips.
//! - `removable_view`: UDisks2 removable drive rows with safe-eject confirmation and async ops.
//! - `tests`: unit tests for grouping, formatting, and single-language copy hygiene.
//! - **Does NOT own**: SMART/fstab inspection (`smart_fstab_card`) or cache cleanup (`cleaner_card`).
//! - **Cycle safety**: `refresh_storage` captures only `WeakRef` widget handles and
//!   `RefreshWeakSlot`; `disk_card.connect_destroy` clears `refresh_storage_slot`.

mod grouping;
mod partitions_view;
mod removable_view;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::probe_storage_overview;

use crate::domains::storage_services::{RefreshSlot, RefreshWeakSlot};
use crate::domains::{DomainCoordinator, build_section_card, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};
use grouping::format_hero_badge;
use partitions_view::{populate_mounts_section, populate_thermals_bar};
use removable_view::{RemovableActionCtx, populate_removable_section};

pub(in crate::domains::storage_services) use grouping::{
    MAX_ERROR_DISPLAY_CHARS, count_unique_filesystems, sanitize_display_text,
};

/// Build `"storage-mounts"` (mounted partitions, NVMe thermals, UDisks2 removable drives).
pub(in crate::domains::storage_services) fn build_mounts_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let (disk_card, disk_actions, disk_body) = build_section_card(
        tr(
            loc,
            "磁盘分区、NVMe 温度与移动存储",
            "Disk Partitions, NVMe Thermals & Removable Drives",
        ),
        Some(tr(
            loc,
            "实时监控各文件系统空间使用率与固态硬盘温度，安全挂载或弹出 UDisks2 外接设备。",
            "Track partition capacity and NVMe temperatures, and mount or eject removable USB/NVMe media via UDisks2.",
        )),
    );

    let thermals_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    disk_actions.append(&thermals_box);

    let refresh_storage_btn = gtk4::Button::with_label(tr(loc, "刷新磁盘", "Refresh"));
    refresh_storage_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_storage_btn);
    disk_actions.append(&refresh_storage_btn);

    let mounts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let removable_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let storage_status = gtk4::Label::new(Some(tr(
        loc,
        "系统核心分区受写保护，仅移动设备支持卸载弹出。",
        "System partitions are protected; only removable media can be unmounted.",
    )));
    storage_status.add_css_class("nd-caption");
    storage_status.set_halign(gtk4::Align::Start);

    disk_body.append(&mounts_box);
    disk_body.append(&removable_box);
    disk_body.append(&storage_status);

    let refresh_storage_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_storage_weak: RefreshWeakSlot = Rc::downgrade(&refresh_storage_slot);

    populate_thermals_bar(&thermals_box, &initial.storage_overview.nvme_thermals);
    populate_mounts_section(&mounts_box, &initial.storage_overview.mounts, loc);
    let init_ctx = RemovableActionCtx {
        rt: runtime,
        status_lbl: &storage_status,
        coord,
        storage_refresh_slot: &refresh_storage_weak,
        locale: loc,
    };
    populate_removable_section(&removable_box, &initial.storage_overview.removable_drives, &init_ctx);

    let refresh_storage: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let m_w = mounts_box.downgrade();
        let t_w = thermals_box.downgrade();
        let r_w = removable_box.downgrade();
        let st_w = storage_status.downgrade();
        let h_w = hero_badge.downgrade();
        let btn_w = refresh_storage_btn.downgrade();
        let slot_r = refresh_storage_weak;
        Rc::new(move || {
            if let Some(btn) = btn_w.upgrade() {
                btn.set_sensitive(false);
            }
            let (rt_c, coord_done, slot_done) = (rt.clone(), coord_c.clone(), slot_r.clone());
            let (m_d, t_d, r_d, st_d, h_d, btn_d) = (
                m_w.clone(), t_w.clone(), r_w.clone(), st_w.clone(), h_w.clone(), btn_w.clone(),
            );
            coord_c.spawn_scoped(&rt, probe_storage_overview(), move |ov| {
                if let Some(btn) = btn_d.upgrade() {
                    btn.set_sensitive(true);
                }
                if let Some(h_done) = h_d.upgrade() {
                    // Preserve the trailing `"· M Units"` half of Domain 7's hero badge.
                    let prev = h_done.text().to_string();
                    h_done.set_text(&format_hero_badge(&prev, &ov.mounts, loc));
                }
                if let (Some(m_done), Some(t_done), Some(r_done), Some(st_done)) =
                    (m_d.upgrade(), t_d.upgrade(), r_d.upgrade(), st_d.upgrade())
                {
                    populate_thermals_bar(&t_done, &ov.nvme_thermals);
                    populate_mounts_section(&m_done, &ov.mounts, loc);
                    let ctx = RemovableActionCtx {
                        rt: &rt_c,
                        status_lbl: &st_done,
                        coord: &coord_done,
                        storage_refresh_slot: &slot_done,
                        locale: loc,
                    };
                    populate_removable_section(&r_done, &ov.removable_drives, &ctx);
                }
            });
        })
    };
    *refresh_storage_slot.borrow_mut() = Some(Rc::clone(&refresh_storage));
    let slot_clear = Rc::clone(&refresh_storage_slot);
    disk_card.connect_destroy(move |_| {
        *slot_clear.borrow_mut() = None;
    });
    let ref_fn = Rc::clone(&refresh_storage);
    refresh_storage_btn.connect_clicked(move |_| ref_fn());

    disk_card
}
