//! Domain 7 Submodule — Disk Partition Mounts, Physical SMART/NVMe Health, Read-Only
//! `/etc/fstab` Mount Table Inspector & Symlink-Safe Cache/Trash Cleaner (`"disks-zram"` sub-tab):
//!
//! - **Owns**:
//!   1. `"storage-mounts"`: Filesystem mountpoint capacity meters, NVMe hwmon thermal pills, and
//!      UDisks2 removable drive mount / safe-eject controls.
//!   2. `"storage-smart-fstab"`: Unprivileged physical block device health & NVMe wear/thermal
//!      inspector (`niridesk_sys::probe_block_devices_health`) paired with a strictly read-only
//!      `/etc/fstab` vs `/proc/mounts` live status table (`niridesk_sys::probe_fstab_mounts`).
//!   3. `"storage-cleaner"`: Symlink-safe `~/.cache/thumbnails` & `~/.local/share/Trash` cleaner.
//! - **Does NOT own**: ZRAM & maintenance guards (`zram_maint.rs`), bootloader/Snapper (`boot_kernels.rs`),
//!   or any privileged write path (`niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: SMART/NVMe health probing strictly avoids auto-`sudo`;
//!   `/etc/fstab` is strictly read-only; destructive Trash emptying requires `confirm_destructive` and
//!   all mutations respect `runtime.read_only_mode`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BlockDeviceHealthInfo, BlockHealthReport, DriveMediaKind, FstabEntry, SafeCacheTarget,
    SmartHealthStatus, StorageOverview, clean_user_cache, inspect_user_caches,
    probe_block_devices_health, probe_fstab_mounts, probe_storage_overview,
    udisks2_mount_removable, udisks2_unmount_removable,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_disclosure, build_group_label,
    build_list, build_list_row, build_section_card, build_tile_grid, clear_box_children,
    confirm_destructive, set_badge_state, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::{RefreshSlot, RefreshWeakSlot};

/// Build `"storage-mounts"` (mounted partitions, NVMe thermals, UDisks2 removable drives).
pub(super) fn build_mounts_card(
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

pub(super) fn count_unique_filesystems(mounts: &[niridesk_sys::DiskTelemetry]) -> usize {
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

/// Build `"storage-smart-fstab"` (physical disk SMART / NVMe health & read-only `/etc/fstab` table).
pub(super) fn build_smart_fstab_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "物理硬盘健康、SMART 与 fstab 挂载表",
            "Physical Drive Health, SMART & Read-Only fstab",
        ),
        Some(tr(
            loc,
            "只读核查物理磁盘型号、容量、NVMe 温度损耗与 SMART 健康状态，并对照检查 /etc/fstab 静态挂载配置。",
            "Inspect physical drive models, capacities, NVMe thermals, and unprivileged SMART health alongside read-only /etc/fstab mount entries.",
        )),
    );

    let summary_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新检测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    let drives_hdr = build_group_label(tr(
        loc,
        "物理存储设备与 SMART 健康状态",
        "Physical Block Devices & SMART Health",
    ));
    body.append(&drives_hdr);

    let drives_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let drives_loading = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取物理硬盘与 SMART 状态…",
        "Probing physical drives and SMART health in the background...",
    )));
    drives_loading.add_css_class("nd-caption");
    drives_loading.set_halign(gtk4::Align::Start);
    drives_box.append(&drives_loading);
    body.append(&drives_box);

    let fstab_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let fstab_loading = gtk4::Label::new(Some(tr(
        loc,
        "正在读取 /etc/fstab 与实时挂载点对照表…",
        "Loading /etc/fstab and comparing with live mounts...",
    )));
    fstab_loading.add_css_class("nd-caption");
    fstab_loading.set_halign(gtk4::Align::Start);
    fstab_box.append(&fstab_loading);
    let fstab_exp = build_disclosure(
        tr(loc, "/etc/fstab 静态挂载表（只读）", "Read-Only /etc/fstab Mount Table"),
        Some(tr(loc, "只读核查", "Read-Only")),
        false,
        &fstab_box,
    );
    body.append(&fstab_exp);

    let safety_note = gtk4::Label::new(Some(tr(
        loc,
        "为防止误配导致系统无法引导，/etc/fstab 仅提供只读核查；只读硬件检测从不自动调用提权。",
        "To prevent boot failures, /etc/fstab is strictly read-only; SMART probes never auto-elevate privileges.",
    )));
    safety_note.add_css_class("nd-caption");
    safety_note.set_halign(gtk4::Align::Start);
    safety_note.set_xalign(0.0);
    safety_note.set_wrap(true);
    body.append(&safety_note);

    let refresh_fn: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let d_box = drives_box;
        let f_box = fstab_box;
        let badge = summary_badge;
        let btn_rf = refresh_btn.clone();
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let d_done = d_box.clone();
            let f_done = f_box.clone();
            let badge_done = badge.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { tokio::join!(probe_block_devices_health(), probe_fstab_mounts()) },
                move |(health, fstab)| {
                    btn_done.set_sensitive(true);
                    set_badge_state(
                        &badge_done,
                        BadgeKind::Ok,
                        &format_smart_fstab_summary(health.devices.len(), fstab.len(), loc),
                    );
                    populate_block_health_ui(&d_done, &health, loc);
                    populate_fstab_ui(&f_done, &fstab, loc);
                },
            );
        })
    };
    refresh_fn();
    {
        let r = Rc::clone(&refresh_fn);
        refresh_btn.connect_clicked(move |_| r());
    }

    card
}

fn format_smart_fstab_summary(drives: usize, fstab_entries: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{drives} 块硬盘 · {fstab_entries} 项挂载"),
        UiLocale::EnUs => format!("{drives} Drives · {fstab_entries} fstab"),
    }
}

fn drive_media_badge(kind: DriveMediaKind, locale: UiLocale) -> &'static str {
    match kind {
        DriveMediaKind::NvmeSsd => "NVMe SSD",
        DriveMediaKind::SataOrVirtualSsd => "SATA SSD",
        DriveMediaKind::Hdd => tr(locale, "机械硬盘 HDD", "HDD"),
        DriveMediaKind::Unknown => tr(locale, "未知介质", "Unknown"),
    }
}

fn smart_status_badge_spec(
    status: SmartHealthStatus,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    match status {
        SmartHealthStatus::Healthy => (
            BadgeKind::Ok,
            tr(locale, "SMART 健康", "SMART Healthy"),
            tr(
                locale,
                "磁盘自检通过，未报告异常扇区或健康告警。",
                "Drive passed SMART self-assessment without reported warnings.",
            ),
        ),
        SmartHealthStatus::Warning => (
            BadgeKind::Warn,
            tr(locale, "SMART 警告", "SMART Warning"),
            tr(
                locale,
                "检测到介质损耗偏高、重映射扇区或介质错误，建议及时备份重要数据。",
                "Elevated wear, reallocated sectors, or media errors reported; back up important data.",
            ),
        ),
        SmartHealthStatus::Failed => (
            BadgeKind::Err,
            tr(locale, "健康异常", "SMART Failed"),
            tr(
                locale,
                "SMART 健康自检未通过，请立即备份数据并排查硬盘故障。",
                "SMART health assessment failed; back up immediately and inspect the drive.",
            ),
        ),
        SmartHealthStatus::PermissionRequired => (
            BadgeKind::Neutral,
            tr(locale, "sysfs 在线", "Sysfs Active"),
            tr(
                locale,
                "详细 SMART 损耗读取需要管理员块设备权限（安全起见不自动提权；型号、容量与温度已由 sysfs 实时读取）。",
                "Detailed smartctl attributes need root device access (never auto-elevated; model, size, and sysfs thermals are live).",
            ),
        ),
        SmartHealthStatus::ToolUnavailable => (
            BadgeKind::Neutral,
            tr(locale, "基础探测", "Basic Info"),
            tr(
                locale,
                "未检测到 smartctl 工具，当前由 sysfs 实时读取硬件型号、容量与温度信息。",
                "smartctl is not installed; displaying live sysfs and lsblk hardware telemetry.",
            ),
        ),
        SmartHealthStatus::Unsupported => (
            BadgeKind::Neutral,
            tr(locale, "无 SMART", "No SMART"),
            tr(
                locale,
                "该虚拟或外接存储设备暂不支持标准 SMART 属性查询。",
                "This virtual or external controller does not expose standard SMART attributes.",
            ),
        ),
    }
}

fn format_drive_meta_line(dev: &BlockDeviceHealthInfo) -> String {
    let mut parts = Vec::new();
    if let Some(ref link) = dev.pcie_link_speed {
        parts.push(link.clone());
    } else if !dev.transport.is_empty() {
        parts.push(dev.transport.to_ascii_uppercase());
    }
    if let Some(ref ser) = dev.serial {
        parts.push(format!("SN:{ser}"));
    }
    if let Some(ref fw) = dev.firmware_rev {
        parts.push(format!("FW:{fw}"));
    }
    parts.join(" · ")
}

fn populate_block_health_ui(
    container: &gtk4::Box,
    report: &BlockHealthReport,
    locale: UiLocale,
) {
    clear_box_children(container);

    if report.devices.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未探测到物理硬盘设备（常见于受限容器环境）。",
            "No physical block devices detected (common inside restricted containers).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let list = build_list();
    for dev in &report.devices {
        let mut sub_parts = Vec::new();
        sub_parts.push(dev.dev_path.clone());
        sub_parts.push(drive_media_badge(dev.media_kind, locale).to_string());
        if dev.size_bytes > 0 {
            sub_parts.push(format_bytes_compact(dev.size_bytes));
        }
        let meta = format_drive_meta_line(dev);
        if !meta.is_empty() {
            sub_parts.push(meta);
        }
        let sub_str = sub_parts.join(" · ");
        let row = build_list_row(
            Some("drive-harddisk-symbolic"),
            &dev.model,
            Some(&sub_str),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(ref s) = row.subtitle {
            s.add_css_class("nd-user-content");
        }

        if let Some(temp) = dev.temp_c {
            let warn_t = dev.temp_crit_c.map_or(75.0, |c| (c - 5.0).max(65.0));
            let kind = if temp >= warn_t {
                BadgeKind::Err
            } else if temp >= 58.0 {
                BadgeKind::Warn
            } else {
                BadgeKind::Ok
            };
            let t_lbl = gtk4::Label::new(None);
            set_badge_state(&t_lbl, kind, &format!("{temp:.0}°C"));
            t_lbl.add_css_class("nd-tabular");
            row.trailing.append(&t_lbl);
        }

        if let Some(wear) = dev.nvme_wear_percent_used {
            let wear_txt = match locale {
                UiLocale::ZhCn => format!("损耗 {wear}%"),
                UiLocale::EnUs => format!("Wear {wear}%"),
            };
            let w_lbl = gtk4::Label::new(None);
            set_badge_state(
                &w_lbl,
                if wear >= 90 {
                    BadgeKind::Err
                } else if wear >= 70 {
                    BadgeKind::Warn
                } else {
                    BadgeKind::Neutral
                },
                &wear_txt,
            );
            w_lbl.add_css_class("nd-tabular");
            row.trailing.append(&w_lbl);
        }

        if let Some(poh) = dev.power_on_hours {
            let poh_txt = format!("{poh}h");
            let p_lbl = gtk4::Label::new(Some(&poh_txt));
            p_lbl.add_css_class("nd-caption");
            p_lbl.add_css_class("nd-tabular");
            row.trailing.append(&p_lbl);
        }

        let (smart_kind, smart_txt, smart_tip) = smart_status_badge_spec(dev.smart_status, locale);
        let smart_pill = gtk4::Label::new(None);
        set_badge_state(&smart_pill, smart_kind, smart_txt);
        smart_pill.set_tooltip_text(Some(smart_tip));
        row.trailing.append(&smart_pill);
        list.append(&row.root);
    }
    container.append(&list);
}

fn populate_fstab_ui(container: &gtk4::Box, entries: &[FstabEntry], locale: UiLocale) {
    clear_box_children(container);

    if entries.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未读取到 /etc/fstab 配置条目。",
            "No /etc/fstab entries found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let list = build_list();
    for entry in entries {
        let src_txt = match &entry.live_source {
            Some(live) if live != &entry.source => format!("{} ({live})", entry.source),
            _ => entry.source.clone(),
        };
        let sub_txt = format!("{} · {} · {}", entry.fs_type, src_txt, entry.options);
        let row = build_list_row(None, &entry.mountpoint, Some(&sub_txt), false);
        row.root.add_css_class("compact");
        row.title.add_css_class("nd-user-content");
        if let Some(ref s) = row.subtitle {
            s.add_css_class("nd-user-content");
        }

        let fs_pill = gtk4::Label::new(Some(&entry.fs_type));
        fs_pill.add_css_class("nd-badge");
        fs_pill.add_css_class("nd-user-content");
        row.trailing.append(&fs_pill);

        let live_badge = gtk4::Label::new(None);
        if entry.live_mounted {
            set_badge_state(
                &live_badge,
                BadgeKind::Ok,
                tr(locale, "已挂载", "Mounted"),
            );
        } else {
            set_badge_state(
                &live_badge,
                BadgeKind::Neutral,
                tr(locale, "未挂载", "Not Mounted"),
            );
        }
        row.trailing.append(&live_badge);
        list.append(&row.root);
    }
    container.append(&list);
}

/// Build `"storage-cleaner"` (symlink-safe thumbnail cache & user trash cleaner).
pub(super) fn build_cleaner_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (clean_card, clean_actions, clean_body) = build_section_card(
        tr(loc, "缓存与回收站清理", "Cache & Trash Cleaner"),
        Some(tr(
            loc,
            "不跟随符号链接安全统计并释放用户缩略图缓存与回收站空间。",
            "Safely measure and reclaim space from user thumbnail cache and trash directories.",
        )),
    );

    let clean_status_badge = gtk4::Label::new(Some(tr(loc, "安全保护已启用", "Symlink-Safe")));
    clean_status_badge.add_css_class("nd-badge");
    clean_status_badge.add_css_class("nd-badge-ok");
    clean_actions.append(&clean_status_badge);

    let clean_grid = build_tile_grid(2);

    let ci = &initial.cache_inspection;
    let thumb_pane = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    thumb_pane.add_css_class("nd-tile");
    let thumb_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    thumb_col.set_hexpand(true);
    let thumb_title = gtk4::Label::new(Some(tr(loc, "缩略图缓存", "Thumbnail Cache")));
    thumb_title.set_tooltip_text(Some("~/.cache/thumbnails"));
    thumb_title.add_css_class("nd-row-title");
    thumb_title.set_halign(gtk4::Align::Start);
    let thumb_sub = gtk4::Label::new(Some(&format_cache_stat(
        ci.thumbnails_bytes,
        ci.thumbnails_files,
        loc,
    )));
    thumb_sub.add_css_class("nd-caption");
    thumb_sub.set_halign(gtk4::Align::Start);
    thumb_col.append(&thumb_title);
    thumb_col.append(&thumb_sub);

    let btn_clean_thumb = gtk4::Button::with_label(tr(loc, "清理缩略图", "Clean Cache"));
    btn_clean_thumb.add_css_class("nd-pill-btn");
    set_pointer(&btn_clean_thumb);
    thumb_pane.append(&thumb_col);
    thumb_pane.append(&btn_clean_thumb);

    let trash_pane = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    trash_pane.add_css_class("nd-tile");
    let trash_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    trash_col.set_hexpand(true);
    let trash_title = gtk4::Label::new(Some(tr(loc, "用户回收站", "Recycle Trash")));
    trash_title.set_tooltip_text(Some("~/.local/share/Trash"));
    trash_title.add_css_class("nd-row-title");
    trash_title.set_halign(gtk4::Align::Start);
    let trash_sub = gtk4::Label::new(Some(&format_cache_stat(
        ci.trash_bytes,
        ci.trash_files,
        loc,
    )));
    trash_sub.add_css_class("nd-caption");
    trash_sub.set_halign(gtk4::Align::Start);
    trash_col.append(&trash_title);
    trash_col.append(&trash_sub);

    let btn_clean_trash = gtk4::Button::with_label(tr(loc, "清空回收站", "Empty Trash"));
    btn_clean_trash.add_css_class("nd-action-danger");
    set_pointer(&btn_clean_trash);
    trash_pane.append(&trash_col);
    trash_pane.append(&btn_clean_trash);

    append_tile_to_grid(&clean_grid, &thumb_pane, 0);
    append_tile_to_grid(&clean_grid, &trash_pane, 0);
    clean_body.append(&clean_grid);

    if runtime.read_only_mode {
        btn_clean_thumb.set_sensitive(false);
        btn_clean_thumb.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        btn_clean_trash.set_sensitive(false);
        btn_clean_trash.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    {
        let rt = runtime.clone();
        let sub_lbl = thumb_sub;
        let badge = clean_status_badge.clone();
        let coord_c = coord.clone();
        btn_clean_thumb.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sub_done = sub_lbl.clone();
            let badge_done = badge.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        let freed =
                            clean_user_cache(SafeCacheTarget::Thumbnails).map_err(|e| e.to_string())?;
                        let after = inspect_user_caches();
                        Ok::<_, String>((freed, after))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((freed, after)) => {
                            sub_done.set_text(&format_cache_stat(
                                after.thumbnails_bytes,
                                after.thumbnails_files,
                                loc,
                            ));
                            let freed_str = format_bytes_compact(freed);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已释放 {freed_str}"),
                                UiLocale::EnUs => format!("Freed {freed_str}"),
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, &msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "清理失败", "Clean Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("清理缩略图缓存失败：{err}"),
                                UiLocale::EnUs => format!("Failed cleaning thumbnails: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let sub_lbl = trash_sub;
        let badge = clean_status_badge;
        let coord_c = coord.clone();
        btn_clean_trash.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let rt_bg = rt.clone();
            let sub_done = sub_lbl.clone();
            let badge_done = badge.clone();
            let coord_done = coord_c.clone();
            let btn_confirm = btn.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "永久清空用户回收站？", "Empty User Trash Permanently?"),
                tr(
                    loc,
                    "回收站中的所有文件将被永久删除且无法恢复。",
                    "All files currently in user Trash will be permanently deleted and cannot be recovered.",
                ),
                tr(loc, "清空回收站", "Empty Trash"),
                move || {
                    btn_confirm.set_sensitive(false);
                    let btn_fin = btn_confirm.clone();
                    let sub_fin = sub_done.clone();
                    let badge_fin = badge_done.clone();
                    let coord_fin = coord_done.clone();
                    coord_done.spawn_scoped(
                        &rt_bg,
                        async move {
                            tokio::task::spawn_blocking(|| {
                                let freed = clean_user_cache(SafeCacheTarget::Trash)
                                    .map_err(|e| e.to_string())?;
                                let after = inspect_user_caches();
                                Ok::<_, String>((freed, after))
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        },
                        move |res| {
                            btn_fin.set_sensitive(true);
                            match res {
                                Ok((freed, after)) => {
                                    sub_fin.set_text(&format_cache_stat(
                                        after.trash_bytes,
                                        after.trash_files,
                                        loc,
                                    ));
                                    let freed_str = format_bytes_compact(freed);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("已释放 {freed_str}"),
                                        UiLocale::EnUs => format!("Freed {freed_str}"),
                                    };
                                    set_badge_state(&badge_fin, BadgeKind::Ok, &msg);
                                    coord_fin.toast(&msg);
                                }
                                Err(err) => {
                                    set_badge_state(
                                        &badge_fin,
                                        BadgeKind::Err,
                                        tr(loc, "清空失败", "Failed"),
                                    );
                                    badge_fin.set_tooltip_text(Some(&err));
                                    coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("清空回收站失败：{err}"),
                                        UiLocale::EnUs => format!("Failed emptying trash: {err}"),
                                    });
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    clean_card
}

pub(super) fn format_cache_stat(bytes: u64, files: usize, locale: UiLocale) -> String {
    let sz = format_bytes_compact(bytes);
    match locale {
        UiLocale::ZhCn => format!("当前占用：{sz}（共 {files} 个文件）"),
        UiLocale::EnUs => format!("Size: {sz} ({files} files)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn storage_cache_and_smart_fstab_copy_pass_single_language_audit() {
        let zero_zh = format_cache_stat(0, 0, UiLocale::ZhCn);
        let zero_en = format_cache_stat(0, 0, UiLocale::EnUs);
        assert!(zero_zh.contains("0") && zero_zh.contains("个文件"));
        assert!(zero_en.contains("0") && zero_en.contains("files"));

        for loc in UiLocale::ALL {
            let sum = format_smart_fstab_summary(4, 12, loc);
            assert_eq!(validate_single_language_copy(loc, &sum), Ok(()));

            for kind in [
                DriveMediaKind::NvmeSsd,
                DriveMediaKind::SataOrVirtualSsd,
                DriveMediaKind::Hdd,
                DriveMediaKind::Unknown,
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, drive_media_badge(kind, loc)),
                    Ok(())
                );
            }

            for st in [
                SmartHealthStatus::Healthy,
                SmartHealthStatus::Warning,
                SmartHealthStatus::Failed,
                SmartHealthStatus::PermissionRequired,
                SmartHealthStatus::ToolUnavailable,
                SmartHealthStatus::Unsupported,
            ] {
                let (_, lbl, tip) = smart_status_badge_spec(st, loc);
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
                assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
            }

            for s in [
                tr(
                    loc,
                    "物理硬盘健康、SMART 与 fstab 挂载表",
                    "Physical Drive Health, SMART & Read-Only fstab",
                ),
                tr(
                    loc,
                    "只读核查物理磁盘型号、容量、NVMe 温度损耗与 SMART 健康状态，并对照检查 /etc/fstab 静态挂载配置。",
                    "Inspect physical drive models, capacities, NVMe thermals, and unprivileged SMART health alongside read-only /etc/fstab mount entries.",
                ),
                tr(loc, "物理存储设备与 SMART 健康状态", "Physical Block Devices & SMART Health"),
                tr(loc, "/etc/fstab 静态挂载表（只读）", "Read-Only /etc/fstab Mount Table"),
                tr(loc, "只读安全核查", "Read-Only"),
                tr(loc, "实时已挂载", "Mounted"),
                tr(loc, "未挂载", "Not Mounted"),
                tr(
                    loc,
                    "为防止误配导致系统无法引导，/etc/fstab 仅提供只读核查；只读硬件检测从不自动调用提权。",
                    "To prevent boot failures, /etc/fstab is strictly read-only; SMART probes never auto-elevate privileges.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }
}
