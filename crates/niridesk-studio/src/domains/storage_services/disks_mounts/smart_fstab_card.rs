//! `"storage-smart-fstab"` card: unprivileged physical SMART/NVMe health inspector and
//! strictly read-only `/etc/fstab` vs `/proc/mounts` live status table.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BlockDeviceHealthInfo, BlockHealthReport, DriveMediaKind, FstabEntry, SmartHealthStatus,
    probe_block_devices_health, probe_fstab_mounts,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_group_label, build_list, build_list_row,
    build_section_card, clear_box_children, set_badge_state, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

/// Build `"storage-smart-fstab"` (physical disk SMART / NVMe health & read-only `/etc/fstab` table).
pub(in crate::domains::storage_services) fn build_smart_fstab_card(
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
        let d_box_w = drives_box.downgrade();
        let f_box_w = fstab_box.downgrade();
        let badge_w = summary_badge.downgrade();
        let btn_rf_w = refresh_btn.downgrade();
        Rc::new(move || {
            if let Some(btn_rf) = btn_rf_w.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_w = btn_rf_w.clone();
            let d_done_w = d_box_w.clone();
            let f_done_w = f_box_w.clone();
            let badge_done_w = badge_w.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { tokio::join!(probe_block_devices_health(), probe_fstab_mounts()) },
                move |(health, fstab)| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    if let Some(badge_done) = badge_done_w.upgrade() {
                        set_badge_state(
                            &badge_done,
                            smart_report_summary_badge_kind(&health.devices),
                            &format_smart_fstab_summary(health.devices.len(), fstab.len(), loc),
                        );
                    }
                    if let Some(d_done) = d_done_w.upgrade() {
                        populate_block_health_ui(&d_done, &health, loc);
                    }
                    if let Some(f_done) = f_done_w.upgrade() {
                        populate_fstab_ui(&f_done, &fstab, loc);
                    }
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

pub(super) fn smart_report_summary_badge_kind(devices: &[BlockDeviceHealthInfo]) -> BadgeKind {
    let mut has_warn = false;
    let mut has_healthy = false;
    for dev in devices {
        match dev.smart_status {
            SmartHealthStatus::Failed => return BadgeKind::Err,
            SmartHealthStatus::Warning => has_warn = true,
            SmartHealthStatus::Healthy => has_healthy = true,
            SmartHealthStatus::PermissionRequired
            | SmartHealthStatus::ToolUnavailable
            | SmartHealthStatus::Unsupported => {}
        }
    }
    if has_warn {
        BadgeKind::Warn
    } else if has_healthy {
        BadgeKind::Ok
    } else {
        BadgeKind::Neutral
    }
}

pub(super) fn format_smart_fstab_summary(drives: usize, fstab_entries: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{drives} 块硬盘 · {fstab_entries} 项挂载"),
        UiLocale::EnUs => {
            let drive_noun = if drives == 1 { "Drive" } else { "Drives" };
            format!("{drives} {drive_noun} · {fstab_entries} fstab")
        }
    }
}

pub(super) fn drive_media_badge(kind: DriveMediaKind, locale: UiLocale) -> &'static str {
    match kind {
        DriveMediaKind::NvmeSsd => "NVMe SSD",
        DriveMediaKind::SataOrVirtualSsd => "SATA SSD",
        DriveMediaKind::Hdd => tr(locale, "机械硬盘 HDD", "HDD"),
        DriveMediaKind::Unknown => tr(locale, "未知介质", "Unknown"),
    }
}

pub(super) fn smart_status_badge_spec(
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

        if let Some(temp) = dev.temp_c.filter(|t| t.is_finite()) {
            let warn_t = dev
                .temp_crit_c
                .filter(|c| c.is_finite())
                .map_or(75.0, |c| (c - 5.0).max(65.0));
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
