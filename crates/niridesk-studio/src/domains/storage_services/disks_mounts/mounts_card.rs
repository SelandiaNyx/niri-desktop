//! `"storage-mounts"` card: filesystem mountpoint capacity meters, NVMe hwmon thermal pills,
//! and UDisks2 removable drive mount / safe-eject controls.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    StorageOverview, probe_storage_overview, udisks2_mount_removable, udisks2_unmount_removable,
};

use super::super::{RefreshSlot, RefreshWeakSlot};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_list, build_list_row, build_section_card,
    clear_box_children, confirm_destructive, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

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

    let refresh_storage_slot: RefreshSlot = Rc::new(std::cell::RefCell::new(None));
    let refresh_storage_weak: RefreshWeakSlot = Rc::downgrade(&refresh_storage_slot);
    populate_storage_ui(
        &mounts_box,
        &thermals_box,
        &removable_box,
        &initial.storage_overview,
        runtime,
        &storage_status,
        coord,
        &refresh_storage_weak,
        loc,
    );

    let refresh_storage: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let m_box = mounts_box;
        let t_box = thermals_box;
        let r_box = removable_box;
        let st_lbl = storage_status;
        let h_badge = hero_badge.clone();
        let btn_rf = refresh_storage_btn.clone();
        let slot_r = refresh_storage_weak;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let rt_c = rt.clone();
            let coord_done = coord_c.clone();
            let m_done = m_box.clone();
            let t_done = t_box.clone();
            let r_done = r_box.clone();
            let st_done = st_lbl.clone();
            let h_done = h_badge.clone();
            let slot_done = slot_r.clone();
            coord_c.spawn_scoped(&rt, probe_storage_overview(), move |ov| {
                btn_done.set_sensitive(true);
                // Preserve the trailing `"· M Units"` half of Domain 7's hero badge.
                let prev = h_done.text().to_string();
                let unit_suffix = prev.split(" · ").nth(1);
                let fs_cnt = count_unique_filesystems(&ov.mounts);
                let mount_head = match loc {
                    UiLocale::ZhCn => format!("{fs_cnt} 个文件系统"),
                    UiLocale::EnUs => format!("{fs_cnt} Disks"),
                };
                let next_badge = match unit_suffix {
                    Some(sfx) => format!("{mount_head} · {sfx}"),
                    None => mount_head,
                };
                h_done.set_text(&next_badge);
                populate_storage_ui(
                    &m_done,
                    &t_done,
                    &r_done,
                    &ov,
                    &rt_c,
                    &st_done,
                    &coord_done,
                    &slot_done,
                    loc,
                );
            });
        })
    };
    *refresh_storage_slot.borrow_mut() = Some(Rc::clone(&refresh_storage));
    {
        let slot_clear = Rc::clone(&refresh_storage_slot);
        disk_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    {
        let ref_fn = Rc::clone(&refresh_storage);
        refresh_storage_btn.connect_clicked(move |_| ref_fn());
    }

    disk_card
}

/// Group `/proc/mounts` entries by backing block device (Rule 1: deduplicates Btrfs subvolumes
/// and bind mounts cleanly across any Arch Linux storage layout without size-matching hacks).
struct GroupedFilesystem<'a> {
    primary: &'a niridesk_sys::DiskTelemetry,
    sub_mounts: Vec<String>,
}

pub(in crate::domains::storage_services) fn count_unique_filesystems(mounts: &[niridesk_sys::DiskTelemetry]) -> usize {
    group_mounts_by_device(mounts).len()
}

fn group_mounts_by_device(mounts: &[niridesk_sys::DiskTelemetry]) -> Vec<GroupedFilesystem<'_>> {
    let mut groups: Vec<(String, Vec<&niridesk_sys::DiskTelemetry>)> = Vec::new();
    for m in mounts {
        let key = if !m.device.trim().is_empty() {
            m.device.trim().to_string()
        } else {
            m.mount_point.display().to_string()
        };
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(m);
        } else {
            groups.push((key, vec![m]));
        }
    }
    groups
        .into_iter()
        .map(|(_, entries)| {
            let primary = entries
                .iter()
                .copied()
                .min_by_key(|d| {
                    let mp = d.mount_point.display().to_string();
                    let is_root = if mp == "/" { 0_usize } else { 1_usize };
                    (is_root, mp.len(), mp)
                })
                .unwrap_or(entries[0]);
            let mut sub_mounts: Vec<String> = entries
                .iter()
                .map(|d| d.mount_point.display().to_string())
                .collect();
            sub_mounts.sort();
            sub_mounts.dedup();
            GroupedFilesystem {
                primary,
                sub_mounts,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn populate_storage_ui(
    mounts_box: &gtk4::Box,
    thermals_box: &gtk4::Box,
    removable_box: &gtk4::Box,
    ov: &StorageOverview,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    storage_refresh_slot: &RefreshWeakSlot,
    locale: UiLocale,
) {
    clear_box_children(mounts_box);
    clear_box_children(thermals_box);
    clear_box_children(removable_box);

    const MAX_NVME_PILLS: usize = 4;
    for sensor in ov.nvme_thermals.iter().take(MAX_NVME_PILLS) {
        let pill = gtk4::Label::new(Some(&format!("NVMe {:.0}°C", sensor.temp_c)));
        pill.add_css_class("nd-badge");
        pill.add_css_class("nd-tabular");
        pill.add_css_class("nd-user-content");
        pill.set_tooltip_text(Some(&format!("{} · {}", sensor.subsystem, sensor.label)));
        thermals_box.append(&pill);
    }
    if ov.nvme_thermals.len() > MAX_NVME_PILLS {
        let extra = ov.nvme_thermals.len() - MAX_NVME_PILLS;
        let more = gtk4::Label::new(Some(&format!("+{extra}")));
        more.add_css_class("nd-badge");
        more.add_css_class("nd-tabular");
        thermals_box.append(&more);
    }

    if ov.mounts.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "暂无已挂载的本地文件系统分区（可点击右上角刷新重试）。",
            "No active local filesystem mount points detected (click Refresh to retry).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_wrap(true);
        mounts_box.append(&empty);
    } else {
        let grouped = group_mounts_by_device(&ov.mounts);
        let fs_list = build_list();
        let mut extra_subvols: Vec<(String, Vec<String>)> = Vec::new();

        for g in &grouped {
            let d = g.primary;
            let mp_str = d.mount_point.display().to_string();
            let short_dev = d
                .device
                .trim()
                .strip_prefix("/dev/")
                .unwrap_or(d.device.trim());
            let mut meta_parts: Vec<String> = Vec::new();
            if !d.fs_type.trim().is_empty() {
                meta_parts.push(d.fs_type.trim().to_string());
            }
            if !short_dev.is_empty() {
                meta_parts.push(short_dev.to_string());
            }
            if g.sub_mounts.len() > 1 {
                let cnt = g.sub_mounts.len();
                meta_parts.push(match locale {
                    UiLocale::ZhCn => format!("{cnt} 个子卷挂载点"),
                    UiLocale::EnUs => format!("{cnt} subvolume mounts"),
                });
                extra_subvols.push((mp_str.clone(), g.sub_mounts.clone()));
            }
            let sub_meta = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));

            let row = build_list_row(
                Some("drive-harddisk-symbolic"),
                &mp_str,
                sub_meta.as_deref(),
                false,
            );
            row.title.add_css_class("nd-user-content");
            if let Some(ref sub_lbl) = row.subtitle {
                sub_lbl.add_css_class("nd-user-content");
            }

            let pb = gtk4::ProgressBar::new();
            pb.add_css_class("nd-meter");
            pb.set_size_request(140, -1);
            pb.set_valign(gtk4::Align::Center);
            pb.update_property(&[gtk4::accessible::Property::Label(&mp_str)]);
            if d.usage_percent >= 96.0 {
                pb.add_css_class("err");
            } else if d.usage_percent >= 90.0 {
                pb.add_css_class("warn");
            }
            pb.set_fraction(f64::from(d.usage_percent / 100.0).clamp(0.0, 1.0));

            let v_lbl = gtk4::Label::new(Some(&format!(
                "{} / {} ({:.0}%)",
                format_bytes_compact(d.used_bytes),
                format_bytes_compact(d.total_bytes),
                d.usage_percent
            )));
            v_lbl.add_css_class("nd-metric-sm");
            v_lbl.set_width_chars(22);
            v_lbl.set_xalign(1.0);
            v_lbl.set_valign(gtk4::Align::Center);

            row.trailing.append(&pb);
            row.trailing.append(&v_lbl);
            fs_list.append(&row.root);
        }
        mounts_box.append(&fs_list);

        if !extra_subvols.is_empty() {
            let total_mps: usize = extra_subvols.iter().map(|(_, v)| v.len()).sum();
            let chips_flow = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .homogeneous(false)
                .min_children_per_line(1)
                .max_children_per_line(6)
                .column_spacing(6)
                .row_spacing(6)
                .hexpand(true)
                .build();
            for (_, mps) in &extra_subvols {
                for mp in mps {
                    let chip = gtk4::Label::new(Some(mp));
                    chip.add_css_class("nd-badge");
                    chip.add_css_class("nd-user-content");
                    chip.set_tooltip_text(Some(mp));
                    let fbc = gtk4::FlowBoxChild::new();
                    fbc.set_focusable(false);
                    fbc.set_child(Some(&chip));
                    chips_flow.insert(&fbc, -1);
                }
            }
            let badge_txt = match locale {
                UiLocale::ZhCn => format!("{total_mps} 个挂载点"),
                UiLocale::EnUs => format!("{total_mps} mounts"),
            };
            let exp = build_disclosure(
                tr(locale, "展开全部子卷与共享挂载点", "All Subvolume & Shared Mount Points"),
                Some(&badge_txt),
                false,
                &chips_flow,
            );
            mounts_box.append(&exp);
        }
    }

    if ov.removable_drives.is_empty() {
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前未插入可移动 USB 或外置存储设备（插入后支持 UDisks2 一键挂载与安全弹出）。",
            "No removable USB or external drives detected (UDisks2 mount and eject appear automatically when connected).",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        removable_box.append(&lbl);
    } else {
        let rem_list = build_list();
        for rem in &ov.removable_drives {
            let display_name = if rem.label.trim().is_empty() {
                rem.block_device.clone()
            } else {
                format!("{} ({})", rem.label.trim(), rem.block_device)
            };
            let row = build_list_row(
                Some("drive-removable-media-symbolic"),
                &display_name,
                rem.mountpoint.as_deref(),
                false,
            );
            row.title.add_css_class("nd-user-content");
            if let Some(ref s) = row.subtitle {
                s.add_css_class("nd-user-content");
            }

            let sz_badge = gtk4::Label::new(Some(&format_bytes_compact(rem.size_bytes)));
            sz_badge.add_css_class("nd-badge");
            sz_badge.add_css_class("nd-tabular");

            let is_mounted = rem.mountpoint.is_some();
            let act_btn = gtk4::Button::with_label(if is_mounted {
                tr(locale, "安全弹出", "Eject")
            } else {
                tr(locale, "挂载设备", "Mount")
            });
            act_btn.add_css_class("nd-pill-btn");
            if rt.read_only_mode {
                act_btn.set_sensitive(false);
                act_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                act_btn.set_tooltip_text(Some(if is_mounted {
                    tr(
                        locale,
                        "安全卸载并弹出此可移动存储设备",
                        "Safely unmount and eject this removable drive",
                    )
                } else {
                    tr(
                        locale,
                        "挂载此可移动存储设备以供文件访问",
                        "Mount this removable drive for file access",
                    )
                }));
            }
            set_pointer(&act_btn);

            let dev_path = rem.block_device.clone();
            let dev_title = display_name;
            let rt_c = rt.clone();
            let st_c = status_lbl.clone();
            let coord_c = coord.clone();
            let slot_c = storage_refresh_slot.clone();
            act_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let btn_run = btn.clone();
                let dev = dev_path.clone();
                let rt_run = rt_c.clone();
                let st_run = st_c.clone();
                let coord_run = coord_c.clone();
                let slot_run = slot_c.clone();
                let do_op = move || {
                    btn_run.set_sensitive(false);
                    let btn_done = btn_run.clone();
                    let st_done = st_run.clone();
                    let coord_done = coord_run.clone();
                    let slot_done = slot_run.clone();
                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            if is_mounted {
                                udisks2_unmount_removable(&dev)
                                    .await
                                    .map(|()| None)
                                    .map_err(|e| e.to_string())
                            } else {
                                udisks2_mount_removable(&dev)
                                    .await
                                    .map(Some)
                                    .map_err(|e| e.to_string())
                            }
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(Some(mp)) => {
                                    let msg = match locale {
                                        UiLocale::ZhCn => format!("已挂载到 {mp}"),
                                        UiLocale::EnUs => format!("Mounted at {mp}"),
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref f) = *slot.borrow()
                                    {
                                        f();
                                    }
                                }
                                Ok(None) => {
                                    let msg = tr(
                                        locale,
                                        "已安全卸载移动设备。",
                                        "Device ejected safely.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref f) = *slot.borrow()
                                    {
                                        f();
                                    }
                                }
                                Err(err) => {
                                    let msg = match locale {
                                        UiLocale::ZhCn => format!("移动设备操作失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Removable drive action failed: {err}")
                                        }
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                };
                if is_mounted {
                    let heading = match locale {
                        UiLocale::ZhCn => format!("卸载并安全弹出 {dev_title}？"),
                        UiLocale::EnUs => format!("Unmount & Eject {dev_title}?"),
                    };
                    confirm_destructive(
                        Some(btn),
                        &heading,
                        tr(
                            locale,
                            "请确认没有正在进行的文件拷贝或打开的文件，卸载后即可安全拔出设备。是否继续？",
                            "Make sure no files are actively being written to this drive before unmounting. Continue?",
                        ),
                        tr(locale, "安全弹出", "Eject"),
                        do_op,
                    );
                } else {
                    do_op();
                }
            });

            row.trailing.append(&sz_badge);
            row.trailing.append(&act_btn);
            rem_list.append(&row.root);
        }
        removable_box.append(&rem_list);
    }
}
