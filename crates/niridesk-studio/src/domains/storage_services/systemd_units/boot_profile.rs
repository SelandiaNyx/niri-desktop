//! `"services-boot-profile"` card (`systemd-analyze time` phase tiles & top-10 blame profiler).
//!
//! - **What this file owns**: `build_boot_profile_card`, `select_top_boot_blame_entries`, and
//!   `populate_boot_profile_ui`.
//! - **Does NOT own**: Live systemd unit lifecycle controls (`units_card.rs`, `unit_rows.rs`) or
//!   merged unit file inspector (`inspector_and_badges.rs`).
//! - **Safety boundaries**: Strictly read-only profiling via `probe_boot_performance` off the GTK
//!   main thread; degrades gracefully inside containers or while boot is still running.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootBlameEntry, BootPerformanceReport, probe_boot_performance};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_section_card,
    clear_box_children, configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::super::LogJumpFn;
use super::inspector_and_badges::{
    build_unit_inspector_button, format_boot_total_badge, format_duration_compact,
};

/// Build `"services-boot-profile"` (Boot Speed & Startup Impact Profiler).
pub(in crate::domains::storage_services) fn build_boot_profile_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (boot_card, boot_actions, boot_body) = build_section_card(
        tr(loc, "启动耗时与服务影响分析", "Boot Speed & Startup Impact"),
        Some(tr(
            loc,
            "统计固件、引导器、内核与用户空间启动阶段耗时，快速定位拖慢开机的后台服务。",
            "Analyze firmware, bootloader, kernel, initrd, and userspace boot stages and rank the slowest startup units.",
        )),
    );

    let boot_total_badge = gtk4::Label::new(Some(tr(loc, "分析中…", "Profiling...")));
    boot_total_badge.add_css_class("nd-badge");
    boot_total_badge.add_css_class("nd-badge-accent");
    boot_total_badge.add_css_class("nd-tabular");
    let btn_boot_refresh = gtk4::Button::with_label(tr(loc, "刷新分析", "Refresh"));
    btn_boot_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_boot_refresh);
    boot_actions.append(&boot_total_badge);
    boot_actions.append(&btn_boot_refresh);

    let boot_content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let boot_loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台采集系统启动耗时指标…",
        "Collecting boot timing metrics in the background...",
    )));
    boot_loading_lbl.add_css_class("nd-caption");
    boot_loading_lbl.set_halign(gtk4::Align::Start);
    boot_content_box.append(&boot_loading_lbl);
    boot_body.append(&boot_content_box);

    let refresh_boot_profile: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let box_w = boot_content_box.downgrade();
        let badge_w = boot_total_badge.downgrade();
        let btn_rf_w = btn_boot_refresh.downgrade();
        let jump_w = Rc::clone(jump_to_unit_logs);
        Rc::new(move || {
            if let Some(btn_rf) = btn_rf_w.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_w = btn_rf_w.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let box_done_w = box_w.clone();
            let badge_done_w = badge_w.clone();
            let jump_done = Rc::clone(&jump_w);
            coord_c.spawn_scoped(&rt, probe_boot_performance(64), move |report| {
                if let Some(btn_done) = btn_done_w.upgrade() {
                    btn_done.set_sensitive(true);
                }
                if let (Some(box_done), Some(badge_done)) =
                    (box_done_w.upgrade(), badge_done_w.upgrade())
                {
                    populate_boot_profile_ui(
                        &box_done,
                        &badge_done,
                        &report,
                        &rt_done,
                        &coord_done,
                        &jump_done,
                        loc,
                    );
                }
            });
        })
    };
    refresh_boot_profile();
    {
        let ref_boot = Rc::clone(&refresh_boot_profile);
        btn_boot_refresh.connect_clicked(move |_| ref_boot());
    }

    boot_card
}

pub(super) fn select_top_boot_blame_entries(
    entries: &[BootBlameEntry],
    cap: usize,
) -> Vec<&BootBlameEntry> {
    let non_device: Vec<&BootBlameEntry> = entries
        .iter()
        .filter(|e| !e.unit.ends_with(".device"))
        .take(cap)
        .collect();
    if !non_device.is_empty() {
        non_device
    } else {
        entries.iter().take(cap).collect()
    }
}

fn populate_boot_profile_ui(
    container: &gtk4::Box,
    badge: &gtk4::Label,
    report: &BootPerformanceReport,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_logs: &LogJumpFn,
    locale: UiLocale,
) {
    clear_box_children(container);

    if !report.available {
        set_badge_state(
            badge,
            BadgeKind::Neutral,
            tr(locale, "暂不可用", "Unavailable"),
        );
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前环境暂不支持启动耗时分析（常见于容器环境或系统启动尚未完成）。",
            "Boot timing breakdown is unavailable in this environment (common inside containers or while boot is in progress).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        container.append(&empty);
        return;
    }

    let total_kind = match report.total_ms {
        Some(ms) if ms >= 45_000 => BadgeKind::Warn,
        _ => BadgeKind::Ok,
    };
    set_badge_state(
        badge,
        total_kind,
        &format_boot_total_badge(report.total_ms, locale),
    );

    let stages: [(&str, Option<u64>); 5] = [
        (tr(locale, "固件初始化", "Firmware"), report.firmware_ms),
        (tr(locale, "引导加载器", "Bootloader"), report.loader_ms),
        (tr(locale, "Linux 内核", "Kernel"), report.kernel_ms),
        (tr(locale, "初始内存盘", "Initrd"), report.initrd_ms),
        (tr(locale, "用户空间", "Userspace"), report.userspace_ms),
    ];
    let active_stages: Vec<(&str, u64)> = stages
        .into_iter()
        .filter_map(|(lbl, opt)| opt.map(|ms| (lbl, ms)))
        .collect();

    if !active_stages.is_empty() {
        let phase_flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .min_children_per_line(2)
            .max_children_per_line(5)
            .column_spacing(8)
            .row_spacing(8)
            .homogeneous(true)
            .hexpand(true)
            .build();
        let denom_ms = report
            .total_ms
            .unwrap_or_else(|| active_stages.iter().map(|(_, m)| *m).sum::<u64>())
            .max(1);

        for (stage_lbl, stage_ms) in &active_stages {
            let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            pane.add_css_class("nd-tile");

            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let k_lbl = gtk4::Label::new(Some(stage_lbl));
            k_lbl.add_css_class("nd-caption");
            k_lbl.set_halign(gtk4::Align::Start);
            k_lbl.set_hexpand(true);

            let dur_str = format_duration_compact(*stage_ms, locale);
            let v_lbl = gtk4::Label::new(Some(&dur_str));
            v_lbl.add_css_class("nd-metric-sm");
            hdr.append(&k_lbl);
            hdr.append(&v_lbl);

            let pb = gtk4::ProgressBar::new();
            pb.add_css_class("nd-meter");
            pb.add_css_class("secondary");
            pb.update_property(&[gtk4::accessible::Property::Label(stage_lbl)]);
            pb.set_fraction((*stage_ms as f64 / denom_ms as f64).clamp(0.03, 1.0));

            pane.append(&hdr);
            pane.append(&pb);
            phase_flow.insert(&pane, -1);
            if let Some(child) = phase_flow.last_child() {
                child.set_focusable(false);
            }
        }
        container.append(&phase_flow);
    }

    let top_units = select_top_boot_blame_entries(&report.blame_entries, 10);
    if top_units.is_empty() {
        let no_blame = gtk4::Label::new(Some(tr(
            locale,
            "暂无单项启动耗时排名数据。",
            "No individual unit startup blame entries reported.",
        )));
        no_blame.add_css_class("nd-caption");
        no_blame.set_halign(gtk4::Align::Start);
        container.append(&no_blame);
        return;
    }

    let max_ms = top_units
        .iter()
        .map(|e| e.duration_ms)
        .max()
        .unwrap_or(1)
        .max(1);

    let list_box = build_list();
    let blame_disc = build_disclosure(
        tr(
            locale,
            "展开启动耗时前十服务单元",
            "Top 10 Slowest Startup Units",
        ),
        None,
        false,
        &list_box,
    );
    for entry in top_units {
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let u_lbl = gtk4::Label::new(Some(&entry.unit));
        u_lbl.add_css_class("nd-row-title");
        u_lbl.add_css_class("nd-user-content");
        u_lbl.set_halign(gtk4::Align::Start);
        u_lbl.set_hexpand(true);
        u_lbl.set_tooltip_text(Some(&entry.unit));
        configure_ellipsize(&u_lbl, 42);

        let dur_disp = format_duration_compact(entry.duration_ms, locale);
        let d_lbl = gtk4::Label::new(Some(&dur_disp));
        d_lbl.add_css_class("nd-metric-sm");
        d_lbl.add_css_class("nd-user-content");
        d_lbl.set_tooltip_text(Some(&entry.duration_label));

        let log_btn = make_pill_button(tr(locale, "查看日志", "View Logs"), false);
        log_btn.set_tooltip_text(Some(tr(
            locale,
            "跳转到日志检视器查看该启动单元的系统日志",
            "Jump to journalctl logs for this boot unit",
        )));
        {
            let u = entry.unit.clone();
            let jump_c = Rc::clone(jump_to_logs);
            log_btn.connect_clicked(move |_| jump_c(&u, false));
        }

        let def_btn = build_unit_inspector_button(
            &entry.unit,
            false,
            rt,
            coord,
            tr(locale, "查看定义", "Inspect Unit"),
            locale,
        );

        top_line.append(&u_lbl);
        top_line.append(&d_lbl);
        top_line.append(&log_btn);
        top_line.append(&def_btn);

        let pb = gtk4::ProgressBar::new();
        pb.add_css_class("nd-meter");
        pb.update_property(&[gtk4::accessible::Property::Label(&entry.unit)]);
        if entry.duration_ms >= 5_000 {
            pb.add_css_class("err");
        } else if entry.duration_ms >= 1_000 {
            pb.add_css_class("warn");
        }
        pb.set_fraction((entry.duration_ms as f64 / max_ms as f64).clamp(0.03, 1.0));

        row.append(&top_line);
        row.append(&pb);
        list_box.append(&row);
    }
    container.append(&blame_disc);
}
