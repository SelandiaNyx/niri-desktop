//! Card `"system-audit"` — 7-layer read-only system health diagnostic panel for Domain 10 Sub-Tab 3.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemHealthAuditReport, run_seven_layer_health_audit};

use super::super::{ConfigsAuditHooks, format_hero_audit_badge};
use super::doctor_export::{
    default_doctor_bundle_path, ensure_tar_gz_extension, export_doctor_bundle_via_ctl,
    format_doctor_bundle_success,
};
use super::helpers::{
    PAC_ERROR_MAX_CHARS, PAC_PATH_MAX_CHARS, audit_row_jump_target, sanitize_audit_text,
    sanitize_pacnew_display_text, severity_badge_copy,
};
use crate::domains::home_dashboard::deep_link_destination_label;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"system-audit"` (7-Layer Read-Only System Health Audit) for Sub-Tab 3 (`"audit"`).
pub(in super::super) fn build_health_audit_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (audit_card, audit_hdr, audit_body) = build_section_card(
        tr(loc, "七层系统健康诊断中心", "7-Layer System Health Audit"),
        Some(tr(
            loc,
            "只读巡检合成器 KDL、显卡 VA-API、PipeWire 管线、桌面门户、字体输入法、ZRAM 存储与安全策略。",
            "Read-only diagnostic across compositor KDL, GPU VA-API, PipeWire audio, portals, fonts/IME, ZRAM swap, and security.",
        )),
    );

    let audit_summary_badge = gtk4::Label::new(Some(tr(loc, "准备就绪", "Ready")));
    audit_summary_badge.add_css_class("nd-badge");
    audit_summary_badge.add_css_class("nd-tabular");
    audit_hdr.append(&audit_summary_badge);

    let btn_run_audit =
        make_pill_button(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"), true);
    audit_hdr.append(&btn_run_audit);

    // Compact zero-PII diagnostic bundle export strip (delegates to `niridesk-ctl doctor --bundle`).
    let bundle_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    bundle_strip.add_css_class("nd-inset");
    bundle_strip.set_hexpand(true);

    let bundle_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    bundle_row.set_hexpand(true);
    bundle_row.set_valign(gtk4::Align::Center);

    let bundle_copy = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bundle_copy.set_hexpand(true);
    let bundle_title = gtk4::Label::new(Some(tr(loc, "脱敏排障诊断包", "Zero-PII Support Bundle")));
    bundle_title.add_css_class("nd-row-title");
    bundle_title.set_halign(gtk4::Align::Start);
    let bundle_desc = gtk4::Label::new(Some(tr(
        loc,
        "聚合系统拓扑、合成器校验、服务状态与近期警告并剥离隐私信息，一键导出可安全分享的 tar.gz 档案。",
        "Packages redacted topology, Niri validation, unit status, and recent warnings into a safe .tar.gz archive.",
    )));
    bundle_desc.add_css_class("nd-caption");
    bundle_desc.set_halign(gtk4::Align::Start);
    bundle_desc.set_wrap(true);
    bundle_desc.set_xalign(0.0);
    bundle_copy.append(&bundle_title);
    bundle_copy.append(&bundle_desc);

    let btn_export_doctor =
        make_pill_button(tr(loc, "导出脱敏诊断包", "Export Support Bundle"), false);
    btn_export_doctor.set_valign(gtk4::Align::Center);
    if runtime.read_only_mode {
        btn_export_doctor.set_sensitive(false);
        btn_export_doctor.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    bundle_row.append(&bundle_copy);
    bundle_row.append(&btn_export_doctor);
    bundle_strip.append(&bundle_row);

    let bundle_status_lbl = gtk4::Label::new(None);
    bundle_status_lbl.add_css_class("nd-caption");
    bundle_status_lbl.set_halign(gtk4::Align::Start);
    bundle_status_lbl.set_wrap(true);
    bundle_status_lbl.set_xalign(0.0);
    bundle_status_lbl.set_visible(false);
    bundle_strip.append(&bundle_status_lbl);

    let bundle_path_lbl = gtk4::Label::new(None);
    bundle_path_lbl.add_css_class("nd-caption");
    bundle_path_lbl.add_css_class("nd-user-content");
    bundle_path_lbl.set_halign(gtk4::Align::Start);
    bundle_path_lbl.set_visible(false);
    configure_ellipsize(&bundle_path_lbl, 64);
    bundle_strip.append(&bundle_path_lbl);

    audit_body.append(&bundle_strip);

    let bundle_busy = Rc::new(Cell::new(false));
    {
        let rt = runtime.clone();
        let coord_b = coord.clone();
        let busy_r = Rc::clone(&bundle_busy);
        let st_lbl = bundle_status_lbl;
        let path_lbl = bundle_path_lbl;

        btn_export_doctor.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let def_path = default_doctor_bundle_path();
            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "导出脱敏排障诊断包 (tar.gz)",
                    "Export Zero-PII Support Bundle (.tar.gz)",
                ))
                .modal(true)
                .build();
            if let Some(parent_dir) = def_path.parent() {
                dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(parent_dir)));
            }
            if let Some(fname) = def_path.file_name().and_then(|s| s.to_str()) {
                dialog.set_initial_name(Some(fname));
            }
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_c = rt.clone();
            let coord_c = coord_b.clone();
            let busy_c = Rc::clone(&busy_r);
            let btn_w = btn.downgrade();
            let st_c = st_lbl.clone();
            let path_c = path_lbl.clone();

            dialog.save(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if busy_c.get() {
                    return;
                }
                let Ok(file) = res else {
                    return;
                };
                let Some(selected_path) = file.path() else {
                    return;
                };
                let dest_path = ensure_tar_gz_extension(selected_path);
                let sock_path = rt_c.socket_path.clone();

                busy_c.set(true);
                if let Some(btn_c) = btn_w.upgrade() {
                    btn_c.set_sensitive(false);
                    btn_c.set_label(tr(loc, "导出中…", "Exporting…"));
                }
                st_c.remove_css_class("error");
                st_c.set_visible(true);
                st_c.set_text(tr(
                    loc,
                    "正在采集系统健康信息并执行脱敏打包…",
                    "Collecting diagnostics and writing redacted archive…",
                ));
                path_c.set_visible(false);

                let busy_done = Rc::clone(&busy_c);
                let btn_done = btn_w.clone();
                let st_done = st_c.clone();
                let path_done = path_c.clone();
                let coord_done = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move { export_doctor_bundle_via_ctl(dest_path, sock_path).await },
                    move |exp_res| {
                        busy_done.set(false);
                        if let Some(btn_done) = btn_done.upgrade() {
                            btn_done.set_label(tr(loc, "导出脱敏诊断包", "Export Support Bundle"));
                            btn_done.set_sensitive(true);
                        }
                        match exp_res {
                            Ok(summary) => {
                                let msg = format_doctor_bundle_success(&summary, loc);
                                st_done.remove_css_class("error");
                                st_done.set_text(&msg);
                                st_done.set_visible(true);
                                path_done.set_text(&sanitize_pacnew_display_text(
                                    &summary.path,
                                    PAC_PATH_MAX_CHARS,
                                ));
                                path_done.set_visible(true);
                                coord_done.toast(&msg);
                            }
                            Err(err) => {
                                st_done.add_css_class("error");
                                let prefix = tr(loc, "导出脱敏诊断包失败", "Failed to export support bundle");
                                let safe = sanitize_pacnew_display_text(&err, PAC_ERROR_MAX_CHARS);
                                st_done.set_text(&if safe.is_empty() {
                                    prefix.to_string()
                                } else {
                                    format!("{prefix}: {safe}")
                                });
                                st_done.set_visible(true);
                                path_done.set_visible(false);
                                coord_done.toast(prefix);
                            }
                        }
                    },
                );
            });
        });
    }

    let audit_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    audit_rows_box.set_hexpand(true);
    audit_body.append(&audit_rows_box);

    let render_audit_report: Rc<dyn Fn(&SystemHealthAuditReport)> = {
        let rows_w = audit_rows_box.clone();
        let sum_w = audit_summary_badge;
        let hero_w = hooks.hero_badge.clone();
        let coord_r = coord.clone();

        Rc::new(move |rep: &SystemHealthAuditReport| {
            clear_box_children(&rows_w);
            let sum_txt = if loc.is_zh() {
                format!(
                    "正常 {} · 提示 {} · 异常 {}",
                    rep.ok_count, rep.warn_count, rep.error_count
                )
            } else {
                format!(
                    "{} OK · {} Warnings · {} Errors",
                    rep.ok_count, rep.warn_count, rep.error_count
                )
            };
            let sum_kind = if rep.error_count > 0 {
                BadgeKind::Err
            } else if rep.warn_count > 0 {
                BadgeKind::Warn
            } else {
                BadgeKind::Ok
            };
            set_badge_state(&sum_w, sum_kind, &sum_txt);
            // Keep the Hero badge format aligned with initial domain build (`mod.rs`).
            set_badge_state(
                &hero_w,
                sum_kind,
                &format_hero_audit_badge(rep.ok_count, rep.items.len(), loc),
            );

            let audit_list = build_list();
            for item in &rep.items {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let idx_pill = gtk4::Label::new(Some(&format!("{:02}", item.layer_index)));
                idx_pill.add_css_class("nd-kbd");
                idx_pill.add_css_class("nd-tabular");
                idx_pill.set_valign(gtk4::Align::Start);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                col.set_hexpand(true);

                let layer_txt = sanitize_audit_text(
                    item.layer_label(loc.is_zh()),
                    "系统诊断层",
                    "Diagnostic Layer",
                    loc,
                );
                let title_txt = sanitize_audit_text(
                    item.title(loc.is_zh()),
                    "系统组件健康检查",
                    "Component Health Check",
                    loc,
                );
                let hdr_line = format!("{layer_txt} — {title_txt}");
                let t_lbl = gtk4::Label::new(Some(&hdr_line));
                t_lbl.add_css_class("nd-row-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 64);

                let detail_txt = sanitize_audit_text(
                    item.detail(loc.is_zh()),
                    "已完成只读状态巡检",
                    "Read-only status check completed",
                    loc,
                );
                let d_lbl = gtk4::Label::new(Some(&detail_txt));
                d_lbl.add_css_class("nd-caption");
                d_lbl.set_halign(gtk4::Align::Start);
                d_lbl.set_wrap(true);
                d_lbl.set_xalign(0.0);

                col.append(&t_lbl);
                col.append(&d_lbl);

                let raw_hint = item.hint(loc.is_zh());
                if !raw_hint.trim().is_empty() {
                    let hint_txt = sanitize_audit_text(
                        raw_hint,
                        "可在软件与安全页查看可选组件建议",
                        "Check Packages & Security for optional tool recommendations",
                        loc,
                    );
                    let h_lbl = gtk4::Label::new(Some(&hint_txt));
                    h_lbl.add_css_class("nd-caption");
                    h_lbl.set_halign(gtk4::Align::Start);
                    h_lbl.set_wrap(true);
                    h_lbl.set_xalign(0.0);
                    col.append(&h_lbl);
                }

                let (sev_txt, sev_kind) = severity_badge_copy(item.severity, loc);
                let sev_badge = gtk4::Label::new(Some(sev_txt));
                sev_badge.add_css_class("nd-badge");
                set_badge_state(&sev_badge, sev_kind, sev_txt);
                sev_badge.set_valign(gtk4::Align::Center);

                row.append(&idx_pill);
                row.append(&col);
                row.append(&sev_badge);
                if let Some((tab, card_id)) = audit_row_jump_target(item) {
                    let dest_tip = deep_link_destination_label(tab, card_id, loc);
                    let jump_btn = make_pill_button(tr(loc, "前往处理", "Open"), false);
                    jump_btn.set_valign(gtk4::Align::Center);
                    jump_btn.set_tooltip_text(Some(dest_tip));
                    jump_btn.update_property(&[gtk4::accessible::Property::Label(dest_tip)]);
                    let coord_j = coord_r.clone();
                    jump_btn.connect_clicked(move |_| coord_j.navigate_to(tab, card_id));
                    row.append(&jump_btn);
                }
                audit_list.append(&row);
            }
            rows_w.append(&audit_list);
        })
    };

    if let Some(ref initial_audit) = initial.health_audit {
        render_audit_report(initial_audit);
    } else {
        let placeholder = gtk4::Label::new(Some(tr(
            loc,
            "点击右上角按钮即可在后台执行七层只读健康体检。",
            "Click Run 7-Layer Health Audit above to inspect all seven desktop layers.",
        )));
        placeholder.add_css_class("nd-caption");
        placeholder.set_halign(gtk4::Align::Start);
        audit_rows_box.append(&placeholder);
    }

    {
        let rt = runtime.clone();
        let niri_dir = runtime
            .niri_root_config
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let render_c = Rc::clone(&render_audit_report);
        let coord_a = coord.clone();

        btn_run_audit.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            btn.set_label(tr(loc, "诊断中…", "Auditing…"));
            let dir_bg = niri_dir.clone();
            let render_done = Rc::clone(&render_c);
            let btn_done = btn.downgrade();
            let coord_done = coord_a.clone();
            coord_a.spawn_scoped(
                &rt,
                async move { run_seven_layer_health_audit(&dir_bg).await },
                move |report| {
                    render_done(&report);
                    if let Some(btn_done) = btn_done.upgrade() {
                        btn_done.set_label(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"));
                        btn_done.set_sensitive(true);
                    }
                    coord_done.toast(tr(
                        loc,
                        "七层系统健康诊断已完成。",
                        "Completed 7-layer system health audit.",
                    ));
                },
            );
        });
    }

    audit_card
}
