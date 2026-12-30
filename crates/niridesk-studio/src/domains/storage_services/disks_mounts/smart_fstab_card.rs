//! `"storage-smart-fstab"` card: unprivileged physical SMART/NVMe health inspector and
//! strictly read-only `/etc/fstab` vs `/proc/self/mountinfo` live status table.

mod drive_view;
mod fstab_view;

use super::sanitize_display_text;
use std::rc::Rc;

const MAX_DISPLAY_FIELD_CHARS: usize = 128;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BlockDeviceHealthInfo, BlockHealthReport, DriveMediaKind, FstabEntry, SmartHealthStatus,
    probe_block_devices_health, timers_smart::inspect_fstab_mounts,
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
            "默认仅列出磁盘和挂载记录。选择一块磁盘并确认后，才会读取温度和健康状态。",
            "Lists drives and mounts. Select a drive and confirm to read its temperature and health.",
        )),
    );

    let summary_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新列表", "Refresh"));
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
        "正在读取磁盘列表…",
        "Reading the drive list…",
    )));
    drives_loading.add_css_class("nd-caption");
    drives_loading.set_halign(gtk4::Align::Start);
    drives_box.append(&drives_loading);
    body.append(&drives_box);

    let note = gtk4::Label::new(None);
    note.add_css_class("nd-caption");
    note.set_wrap(true);
    note.set_xalign(0.0);
    body.append(&note);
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
        tr(
            loc,
            "/etc/fstab 静态挂载表（只读）",
            "Read-Only /etc/fstab Mount Table",
        ),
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

    let refresh_fn: Rc<dyn Fn()> =
        {
            let rt = runtime.clone();
            let coord_c = coord.clone();
            let d_box_w = drives_box.downgrade();
            let note = note.downgrade();
            let generation = Rc::new(std::cell::Cell::new(0_u64));
            let f_box_w = fstab_box.downgrade();
            let badge_w = summary_badge.downgrade();
            let btn_rf_w = refresh_btn.downgrade();
            Rc::new(move || {
                if let Some(btn_rf) = btn_rf_w.upgrade() {
                    btn_rf.set_sensitive(false);
                }
                let ticket = generation.get().saturating_add(1);
                generation.set(ticket);
                let active = Rc::clone(&generation);
                let note = note.clone();
                let btn_done_w = btn_rf_w.clone();
                let d_done_w = d_box_w.clone();
                let f_done_w = f_box_w.clone();
                let badge_done_w = badge_w.clone();
                let (runtime, coord) = (rt.clone(), coord_c.clone());
                coord_c.spawn_scoped(
                &rt,
                async move { tokio::join!(probe_block_devices_health(), inspect_fstab_mounts()) },
                move |(health, fstab)| {
                    if ticket != active.get() {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    if let Some(badge_done) = badge_done_w.upgrade() {
                        set_badge_state(
                            &badge_done,
                            smart_report_summary_badge_kind(&health.devices),
                            &format_smart_fstab_summary(
                                health.devices.len(),
                                fstab.entries.len(),
                                loc,
                            ),
                        );
                    }
                    if let Some(d_done) = d_done_w.upgrade() {
                        drive_view::populate(&d_done,health,drive_view::Panel {
                            runtime,coord,current:active,ticket,badge:badge_done_w,
                            entries:fstab.entries.len(),loc,
                        });
                    }
                    if let (Some(f_done), Some(note)) = (f_done_w.upgrade(), note.upgrade()) {
                        fstab_view::populate(&f_done, &note, &fstab, loc);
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
            SmartHealthStatus::Warning | SmartHealthStatus::Incomplete => has_warn = true,
            SmartHealthStatus::Healthy => has_healthy = true,
            SmartHealthStatus::NotChecked
            | SmartHealthStatus::PermissionRequired
            | SmartHealthStatus::ToolUnavailable
            | SmartHealthStatus::Unsupported => {}
        }
    }
    if has_warn {
        BadgeKind::Warn
    } else if has_healthy
        && devices
            .iter()
            .all(|d| d.smart_status == SmartHealthStatus::Healthy)
    {
        BadgeKind::Ok
    } else {
        BadgeKind::Neutral
    }
}

pub(super) fn format_smart_fstab_summary(
    drives: usize,
    fstab_entries: usize,
    locale: UiLocale,
) -> String {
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
        DriveMediaKind::SataOrVirtualSsd => tr(locale, "非旋转介质", "Non-rotating"),
        DriveMediaKind::Hdd => tr(locale, "机械硬盘 HDD", "HDD"),
        DriveMediaKind::Unknown => tr(locale, "未知介质", "Unknown"),
    }
}

pub(super) fn smart_status_badge_spec(
    status: SmartHealthStatus,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    match status {
        SmartHealthStatus::NotChecked => (
            BadgeKind::Neutral,
            tr(locale, "未检查", "Not checked"),
            tr(
                locale,
                "确认后才会读取温度和健康状态。",
                "Temperature and health are read only after confirmation.",
            ),
        ),
        SmartHealthStatus::Incomplete => (
            BadgeKind::Warn,
            tr(locale, "读取不完整", "Incomplete"),
            tr(
                locale,
                "部分检查未完成，无法确认磁盘是否健康。",
                "Some checks did not complete. Drive health could not be verified.",
            ),
        ),
        SmartHealthStatus::Healthy => (
            BadgeKind::Ok,
            tr(locale, "SMART 健康", "SMART Healthy"),
            tr(
                locale,
                "当前健康报告未列出异常。",
                "The current SMART report shows no warnings.",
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
            tr(locale, "权限不足", "Access denied"),
            tr(
                locale,
                "当前账户无权读取磁盘健康记录，未申请管理员权限。",
                "This account cannot read the health log. No administrator access was requested.",
            ),
        ),
        SmartHealthStatus::ToolUnavailable => (
            BadgeKind::Neutral,
            tr(locale, "工具不可用", "Tool unavailable"),
            tr(
                locale,
                "系统未提供可验证的磁盘健康工具。若有可读取的温度，仍会显示。",
                "No verified health tool was found. Temperature is shown when available.",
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

/// Format an NVMe temperature pill, falling back safely for non-finite readings.
pub(super) fn format_nvme_temp_pill(temp_c: f32) -> String {
    if temp_c.is_finite() {
        let normalized = if temp_c == 0.0 { 0.0 } else { temp_c };
        format!("NVMe {normalized:.0}°C")
    } else {
        "NVMe --°C".to_string()
    }
}

/// Combine transport and negotiated link details, omitting empty segments.
pub(super) fn format_sensor_tooltip(subsystem: &str, label: &str) -> Option<String> {
    let sub = sanitize_display_text(subsystem, MAX_DISPLAY_FIELD_CHARS);
    let lbl = sanitize_display_text(label, MAX_DISPLAY_FIELD_CHARS);
    match (sub.is_empty(), lbl.is_empty()) {
        (true, true) => None,
        (false, true) => Some(sub),
        (true, false) => Some(lbl),
        (false, false) => Some(format!("{sub} · {lbl}")),
    }
}
