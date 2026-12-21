//! Domain 10 Sub-Tab 3 (`"audit"`) — 7-Layer System Health Audit (`"system-audit"`) &
//! Arch `.pacnew`/`.pacsave` Scanner, Unified Diff Preview & Polkit Safe Resolver (`"pacnew-resolver"`).
//!
//! - **What this file owns**:
//!   1. Card `"system-audit"`: 7-layer read-only diagnostic (`run_seven_layer_health_audit`) across
//!      compositor KDL, GPU VA-API, PipeWire audio, XDG portals, fonts/IME, ZRAM/THP, and security,
//!      rendering a finding-aware `"前往处理"` / `"Open"` jump button on every non-OK row via
//!      `deep_link_for_audit_item`.
//!   2. Card `"pacnew-resolver"`: Bounded `/etc` recursive scanner (`scan_pac_files`) pairing
//!      `*.pacnew` / `*.pacsave` files with their live configs, showing clean unified diffs (or
//!      root-read / binary / auth-guard notices) in an expandable diff inspector panel, and running
//!      Polkit-authenticated transactional resolve actions (`apply_pacnew_via_polkit` and
//!      `remove_pac_file_via_polkit`) with automatic backup to
//!      `$XDG_STATE_HOME/niridesk/config-backups/`.
//! - **Explicitly does NOT touch**: Never invokes `pkexec` during initial render or `read_only_mode`,
//!   never overwrites critical authentication files (`shadow`, `gshadow`, `passwd`, `group`,
//!   `sudoers`, `polkit-1`, `crypttab`), and never accesses paths outside `/etc`.
//! - **Fault-isolation & safety boundaries**: Background `/etc` scans skip root-only subdirs
//!   silently and update via `coord.spawn_scoped`; raw system/PCI strings & file paths carry
//!   `.nd-user-content` or pass through `sanitize_audit_text`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AuditSeverity, HealthAuditItem, PacFileEntry, PacFileKind, PacScanReport,
    SystemHealthAuditReport, apply_pacnew_via_polkit, remove_pac_file_via_polkit,
    run_seven_layer_health_audit, scan_pac_files,
};

use super::{
    BoolTriggerSlot, ConfigsAuditHooks, PolkitOpError, classify_polkit_error,
    format_hero_audit_badge,
};
use crate::domains::home_dashboard::{deep_link_destination_label, deep_link_for_audit_item};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_empty_state, build_list, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, make_pill_button,
    set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Resolve the exact `(StudioTab, card_id)` jump target for an audit row when non-OK (`Warn`/`Error`).
pub(super) fn audit_row_jump_target(item: &HealthAuditItem) -> Option<(StudioTab, &'static str)> {
    (item.severity != AuditSeverity::Ok).then(|| deep_link_for_audit_item(item))
}

pub(super) fn severity_badge_copy(sev: AuditSeverity, loc: UiLocale) -> (&'static str, BadgeKind) {
    match (sev, loc) {
        (AuditSeverity::Ok, UiLocale::ZhCn) => ("正常", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::ZhCn) => ("提示", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::ZhCn) => ("异常", BadgeKind::Err),
        (AuditSeverity::Ok, UiLocale::EnUs) => ("OK", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::EnUs) => ("Warning", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::EnUs) => ("Error", BadgeKind::Err),
    }
}

/// Guarantee every dynamic audit string (which may embed raw PCI ID database strings or
/// `"unknown"`) passes `validate_single_language_copy`.
pub(super) fn sanitize_audit_text(
    raw: &str,
    fallback_zh: &str,
    fallback_en: &str,
    loc: UiLocale,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match loc {
        UiLocale::EnUs => {
            if !contains_cjk(trimmed)
                && validate_single_language_copy(DesignLocale::EnUs, trimmed).is_ok()
            {
                trimmed.to_string()
            } else {
                fallback_en.to_string()
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok() {
                return trimmed.to_string();
            }
            let normalized = trimmed
                .replace("Intel Corporation", "Intel")
                .replace("Graphics", "图形核心")
                .replace("Device", "设备")
                .replace("Corporation", "")
                .replace("unknown", "未知");
            if validate_single_language_copy(DesignLocale::ZhCn, &normalized).is_ok() {
                normalized
            } else {
                fallback_zh.to_string()
            }
        }
    }
}

pub(super) fn format_pac_count_badge(count: usize, loc: UiLocale) -> (String, BadgeKind) {
    if count == 0 {
        (
            tr(loc, "0 项待处理", "0 Pending").to_string(),
            BadgeKind::Ok,
        )
    } else if loc.is_zh() {
        (format!("{count} 项待处理"), BadgeKind::Warn)
    } else {
        (format!("{count} Pending"), BadgeKind::Warn)
    }
}

pub(super) fn format_pac_kind_badge(kind: PacFileKind) -> &'static str {
    kind.suffix()
}

pub(super) fn format_pac_status_badge(
    entry: &PacFileEntry,
    loc: UiLocale,
) -> (&'static str, BadgeKind) {
    if entry.is_sensitive_auth {
        (
            tr(loc, "敏感认证保护", "Protected Auth"),
            BadgeKind::Err,
        )
    } else if entry.requires_root_read {
        (
            tr(loc, "需管理员读取", "Root Read Needed"),
            BadgeKind::Warn,
        )
    } else if entry.identical {
        (tr(loc, "内容一致", "Identical"), BadgeKind::Ok)
    } else if !entry.live_exists {
        (tr(loc, "现行配置缺失", "Live Missing"), BadgeKind::Warn)
    } else {
        (tr(loc, "存在差异", "Differs"), BadgeKind::Warn)
    }
}

/// Build Card `"system-audit"` (7-Layer Read-Only System Health Audit) for Sub-Tab 3 (`"audit"`).
pub(super) fn build_health_audit_card(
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
        let btn_self = btn_run_audit.clone();
        let coord_a = coord.clone();

        btn_run_audit.connect_clicked(move |_| {
            btn_self.set_sensitive(false);
            btn_self.set_label(tr(loc, "诊断中…", "Auditing…"));
            let dir_bg = niri_dir.clone();
            let render_done = Rc::clone(&render_c);
            let btn_done = btn_self.clone();
            let coord_done = coord_a.clone();
            coord_a.spawn_scoped(
                &rt,
                async move { run_seven_layer_health_audit(&dir_bg).await },
                move |report| {
                    render_done(&report);
                    btn_done.set_label(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"));
                    btn_done.set_sensitive(true);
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

/// Build Card `"pacnew-resolver"` (Arch `.pacnew`/`.pacsave` Scanner & Safe Diff Resolver).
pub(super) fn build_pacnew_resolver_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Arch pacnew 与 pacsave 更新残留合并",
            "Arch .pacnew & .pacsave Diff Resolver",
        ),
        Some(tr(
            loc,
            "有界扫描 /etc 下的 .pacnew 与 .pacsave 文件（深度上限 4 层），支持统一差异预览与 Polkit 备份后安全合并或清理。",
            "Bounded scan of /etc (max depth 4) for .pacnew and .pacsave files with unified diff preview and Polkit backup-first resolution.",
        )),
    );
    card.set_vexpand(true);
    body.set_vexpand(true);

    let count_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Scanning...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let scan_btn = make_pill_button(tr(loc, "扫描 /etc", "Scan /etc"), false);
    actions.append(&count_badge);
    actions.append(&scan_btn);

    let scan_meta_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台扫描 /etc 中的 .pacnew 与 .pacsave 文件…",
        "Scanning /etc for .pacnew and .pacsave files in the background...",
    )));
    scan_meta_lbl.add_css_class("nd-caption");
    scan_meta_lbl.set_halign(gtk4::Align::Start);
    scan_meta_lbl.set_wrap(true);
    scan_meta_lbl.set_xalign(0.0);
    body.append(&scan_meta_lbl);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    list_box.set_hexpand(true);
    list_box.set_vexpand(true);
    body.append(&list_box);

    // Collapsible Unified Diff Inspector Panel
    let diff_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    diff_panel.add_css_class("nd-inset");
    diff_panel.set_visible(false);

    let diff_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let diff_title = gtk4::Label::new(Some(tr(loc, "差异预览", "Unified Diff Preview")));
    diff_title.add_css_class("nd-row-title");
    let diff_target_lbl = gtk4::Label::new(None);
    diff_target_lbl.add_css_class("nd-caption");
    diff_target_lbl.add_css_class("nd-user-content");
    diff_target_lbl.set_halign(gtk4::Align::Start);
    diff_target_lbl.set_hexpand(true);
    configure_ellipsize(&diff_target_lbl, 56);
    let btn_close_diff = make_pill_button(tr(loc, "关闭预览", "Close Diff"), false);
    diff_hdr.append(&diff_title);
    diff_hdr.append(&diff_target_lbl);
    diff_hdr.append(&btn_close_diff);
    diff_panel.append(&diff_hdr);

    let diff_note_lbl = gtk4::Label::new(None);
    diff_note_lbl.add_css_class("nd-caption");
    diff_note_lbl.set_halign(gtk4::Align::Start);
    diff_note_lbl.set_wrap(true);
    diff_note_lbl.set_xalign(0.0);
    diff_panel.append(&diff_note_lbl);

    let diff_buffer = gtk4::TextBuffer::new(None);
    let diff_view = gtk4::TextView::with_buffer(&diff_buffer);
    diff_view.set_monospace(true);
    diff_view.set_editable(false);
    diff_view.set_top_margin(6);
    diff_view.set_bottom_margin(6);
    diff_view.set_left_margin(10);
    diff_view.set_right_margin(10);
    diff_view.add_css_class("nd-code-editor");
    diff_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "pacnew 与现行配置差异对比文本",
        "Pacnew unified diff preview text",
    ))]);

    let diff_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .hexpand(true)
        .vexpand(true)
        .child(&diff_view)
        .build();
    diff_scroll.add_css_class("nd-code-scroll");
    diff_panel.append(&diff_scroll);

    {
        let dp = diff_panel.clone();
        btn_close_diff.connect_clicked(move |_| {
            dp.set_visible(false);
        });
    }
    body.append(&diff_panel);

    let report_state: Rc<RefCell<PacScanReport>> = Rc::new(RefCell::new(PacScanReport::default()));
    let scan_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let probed_once = Rc::new(Cell::new(false));
    let op_busy = Rc::new(Cell::new(false));
    let trigger_scan_slot: BoolTriggerSlot = Rc::new(RefCell::new(None));

    // Weak handle breaks `trigger_scan_slot -> trigger_scan -> render_pacnew -> btn -> scan_c`.
    let weak_scan_slot = Rc::downgrade(&trigger_scan_slot);

    let render_pacnew: Rc<dyn Fn()> = {
        let rep_ref = Rc::clone(&report_state);
        let err_ref = Rc::clone(&scan_error);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&op_busy);
        let lb = list_box;
        let cnt_b = count_badge;
        let meta_w = scan_meta_lbl.clone();
        let scan_btn_w = scan_btn.clone();
        let dp = diff_panel;
        let dt_lbl = diff_target_lbl;
        let dn_lbl = diff_note_lbl;
        let d_buf = diff_buffer;
        let d_sc = diff_scroll;
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let hooks_p = hooks.clone();
        let scan_slot_weak = weak_scan_slot.clone();
        type WeakRenderSlot = Rc<RefCell<Option<std::rc::Weak<dyn Fn()>>>>;
        let self_render_slot: WeakRenderSlot = Rc::new(RefCell::new(None));
        let self_render_inner = Rc::clone(&self_render_slot);

        let render_rc: Rc<dyn Fn()> = Rc::new(move || {
            clear_box_children(&lb);
            let is_busy = busy_r.get();
            scan_btn_w.set_sensitive(!is_busy);

            if !probed_r.get() {
                set_badge_state(&cnt_b, BadgeKind::Neutral, tr(loc, "扫描中…", "Scanning..."));
                return;
            }

            if let Some(ref err_msg) = *err_ref.borrow() {
                dp.set_visible(false);
                set_badge_state(&cnt_b, BadgeKind::Err, tr(loc, "扫描失败", "Scan Failed"));
                meta_w.add_css_class("error");
                let summary = match loc {
                    UiLocale::ZhCn => format!("扫描 /etc 失败，无法确认是否存在残留配置：{err_msg}"),
                    UiLocale::EnUs => format!("Failed scanning /etc for .pacnew/.pacsave files: {err_msg}"),
                };
                meta_w.set_text(&summary);

                let err_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                err_row.add_css_class("nd-inset");
                let err_badge = gtk4::Label::new(Some(tr(loc, "错误", "Error")));
                err_badge.add_css_class("nd-badge");
                err_badge.add_css_class("nd-badge-err");
                let err_lbl = gtk4::Label::new(Some(&summary));
                err_lbl.add_css_class("nd-caption");
                err_lbl.add_css_class("nd-user-content");
                err_lbl.set_halign(gtk4::Align::Start);
                err_lbl.set_wrap(true);
                err_lbl.set_xalign(0.0);
                err_row.append(&err_badge);
                err_row.append(&err_lbl);
                lb.append(&err_row);
                return;
            }

            meta_w.remove_css_class("error");
            let rep = rep_ref.borrow().clone();
            let (cnt_txt, cnt_kind) = format_pac_count_badge(rep.entries.len(), loc);
            set_badge_state(&cnt_b, cnt_kind, &cnt_txt);

            let meta_txt = match (loc.is_zh(), rep.truncated_by_limit) {
                (true, false) => format!(
                    "已巡检 {} 项，安全跳过 {} 个仅限管理员读取的子目录（深度上限 4 层）。所有修复操作前均先备份至 XDG 本地状态目录下的配置备份目录。",
                    rep.scanned_entries, rep.skipped_unreadable_dirs
                ),
                (true, true) => format!(
                    "已巡检 {} 项（达到扫描上限，结果已截断），安全跳过 {} 个仅限管理员读取的子目录。所有修复操作前均先备份至 XDG 本地状态目录下的配置备份目录。",
                    rep.scanned_entries, rep.skipped_unreadable_dirs
                ),
                (false, false) => format!(
                    "Scanned {} entries, silently skipped {} root-only subdirs (max depth 4). Backups are saved to $XDG_STATE_HOME/niridesk/config-backups/ before any change.",
                    rep.scanned_entries, rep.skipped_unreadable_dirs
                ),
                (false, true) => format!(
                    "Scanned {} entries (limit reached; results truncated), silently skipped {} root-only subdirs. Backups are saved to $XDG_STATE_HOME/niridesk/config-backups/ before any change.",
                    rep.scanned_entries, rep.skipped_unreadable_dirs
                ),
            };
            meta_w.set_text(&meta_txt);

            if rep.entries.is_empty() {
                dp.set_visible(false);
                let clean_state = build_empty_state(
                    "emblem-ok-symbolic",
                    tr(
                        loc,
                        "系统配置目录干净，无需合并残留文件",
                        "No Pending .pacnew or .pacsave Files",
                    ),
                    tr(
                        loc,
                        "当前 /etc 下未发现待处理的 .pacnew 或 .pacsave 配置文件。当 Arch 滚动更新修改默认系统配置时，新模板会出现在这里供你一键对比差异并安全合并。",
                        "No pending .pacnew or .pacsave files found under /etc. Whenever Arch rolling updates ship new upstream config defaults, they appear here for diff review and backup-first merging.",
                    ),
                );
                clean_state.set_vexpand(true);
                clean_state.set_valign(gtk4::Align::Center);
                lb.append(&clean_state);
                return;
            }

            let action_busy_tip = tr(loc, "正在执行另一项操作，请稍候", "Another operation is in progress");
            let pac_list = build_list();
            for entry in &rep.entries {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                col.set_hexpand(true);

                let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let kind_badge = gtk4::Label::new(Some(format_pac_kind_badge(entry.kind)));
                kind_badge.add_css_class("nd-badge");
                kind_badge.add_css_class("nd-badge-accent");

                let (st_txt, st_kind) = format_pac_status_badge(entry, loc);
                let st_badge = gtk4::Label::new(Some(st_txt));
                st_badge.add_css_class("nd-badge");
                set_badge_state(&st_badge, st_kind, st_txt);

                let pac_disp = entry.pac_path.display().to_string();
                let pac_lbl = gtk4::Label::new(Some(&pac_disp));
                pac_lbl.add_css_class("nd-row-title");
                pac_lbl.add_css_class("nd-user-content");
                pac_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&pac_lbl, 42);

                top_line.append(&kind_badge);
                top_line.append(&st_badge);
                top_line.append(&pac_lbl);
                col.append(&top_line);

                let live_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let pair_prefix = gtk4::Label::new(Some(tr(
                    loc,
                    "对应现行配置：",
                    "Paired live config:",
                )));
                pair_prefix.add_css_class("nd-caption");
                let live_lbl = gtk4::Label::new(Some(&entry.live_path.display().to_string()));
                live_lbl.add_css_class("nd-caption");
                live_lbl.add_css_class("nd-user-content");
                live_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&live_lbl, 46);
                live_row.append(&pair_prefix);
                live_row.append(&live_lbl);
                col.append(&live_row);

                let btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                btn_box.set_valign(gtk4::Align::Center);

                let btn_view = make_pill_button(tr(loc, "查看差异", "View Diff"), false);
                let view_a11y = if loc.is_zh() {
                    format!("查看差异 {pac_disp}")
                } else {
                    format!("View diff for {pac_disp}")
                };
                btn_view.update_property(&[gtk4::accessible::Property::Label(&view_a11y)]);
                {
                    let entry_c = entry.clone();
                    let dp_c = dp.clone();
                    let dt_c = dt_lbl.clone();
                    let dn_c = dn_lbl.clone();
                    let db_c = d_buf.clone();
                    let ds_c = d_sc.clone();
                    btn_view.connect_clicked(move |_| {
                        dt_c.set_text(&format!(
                            "{}  ↔  {}",
                            entry_c.live_path.display(),
                            entry_c.pac_path.display()
                        ));
                        if entry_c.requires_root_read {
                            ds_c.set_visible(false);
                            dn_c.set_text(tr(
                                loc,
                                "该文件或对应现行配置仅限管理员读取（如 0600 权限），无法在非特权状态下直接生成差异，请在终端以管理员权限审阅合并。",
                                "Root-read permissions (e.g. 0600) are required to inspect this file; review and merge manually with elevated privileges.",
                            ));
                        } else if entry_c.is_binary {
                            ds_c.set_visible(false);
                            dn_c.set_text(tr(
                                loc,
                                "文件内容包含二进制数据或超出预览大小上限，无法以文本差异展示。",
                                "File is binary or exceeds text diff preview size limit.",
                            ));
                        } else if entry_c.identical {
                            ds_c.set_visible(false);
                            dn_c.set_text(tr(
                                loc,
                                "两者文本内容完全一致，可安全执行「备份并清理」移除冗余文件。",
                                "Contents are byte-identical to the live config; safe to backup and remove.",
                            ));
                        } else if let Some(ref diff) = entry_c.diff_text {
                            dn_c.set_text(if entry_c.is_sensitive_auth {
                                tr(
                                    loc,
                                    "注意：此文件属于关键账户或认证安全文件，已锁定一键覆盖以防系统无法登录，请参考下方差异人工审阅。",
                                    "Warning: critical authentication/credential file — auto-overwrite is locked; review diff below and merge manually.",
                                )
                            } else if !entry_c.live_exists {
                                tr(
                                    loc,
                                    "现行目标文件不存在，下方展示待合并文件完整新增内容。",
                                    "Live config file does not exist; full file additions shown below.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已生成统一差异（- 为现行配置，+ 为新配置内容）。",
                                    "Unified diff (- live config, + incoming file).",
                                )
                            });
                            db_c.set_text(diff);
                            ds_c.set_visible(true);
                        }
                        dp_c.set_visible(true);
                    });
                }
                btn_box.append(&btn_view);

                if entry.kind == PacFileKind::Pacnew {
                    let btn_apply =
                        make_pill_button(tr(loc, "备份并应用 .pacnew", "Backup & Apply"), true);
                    let apply_a11y = if loc.is_zh() {
                        format!("备份并应用 {pac_disp}")
                    } else {
                        format!("Backup and apply {pac_disp}")
                    };
                    btn_apply.update_property(&[gtk4::accessible::Property::Label(&apply_a11y)]);
                    if rt.read_only_mode {
                        btn_apply.set_sensitive(false);
                        btn_apply.set_tooltip_text(Some(ro_tip));
                    } else if entry.is_sensitive_auth {
                        btn_apply.set_sensitive(false);
                        btn_apply.set_tooltip_text(Some(tr(
                            loc,
                            "关键身份认证或凭据文件禁止自动覆盖，请人工合并检查",
                            "Critical auth/credential file cannot be auto-overwritten; merge manually",
                        )));
                    } else if entry.requires_root_read {
                        btn_apply.set_sensitive(false);
                        btn_apply.set_tooltip_text(Some(tr(
                            loc,
                            "需要管理员读取权限后方可安全备份并应用",
                            "Requires root read access before safe backup and apply",
                        )));
                    } else if is_busy {
                        btn_apply.set_sensitive(false);
                        btn_apply.set_tooltip_text(Some(action_busy_tip));
                    } else {
                        let pac_p = entry.pac_path.clone();
                        let live_p = entry.live_path.clone();
                        let rt_c = rt.clone();
                        let coord_c = coord_p.clone();
                        let busy_c = Rc::clone(&busy_r);
                        let meta_c = meta_w.clone();
                        let hooks_c = hooks_p.clone();
                        let scan_c = scan_slot_weak.clone();
                        let rerender_c = Rc::clone(&self_render_inner);
                        let dp_c = dp.clone();
                        btn_apply.connect_clicked(move |b| {
                            if rt_c.read_only_mode || busy_c.get() {
                                return;
                            }
                            let body = if loc.is_zh() {
                                format!(
                                    "将先同时备份现行配置 {} 与新文件 {} 至本地备份目录，再通过管理员鉴权以 .pacnew 覆盖生效并清理残留。是否继续？",
                                    live_p.display(),
                                    pac_p.display()
                                )
                            } else {
                                format!(
                                    "Back up both {} and {} to $XDG_STATE_HOME/niridesk/config-backups/ and apply .pacnew over the live config via Polkit?",
                                    live_p.display(),
                                    pac_p.display()
                                )
                            };
                            let pac_bg = pac_p.clone();
                            let rt_run = rt_c.clone();
                            let coord_run = coord_c.clone();
                            let busy_run = Rc::clone(&busy_c);
                            let meta_run = meta_c.clone();
                            let hooks_run = hooks_c.clone();
                            let scan_run = scan_c.clone();
                            let rerender_run = Rc::clone(&rerender_c);
                            let dp_run = dp_c.clone();
                            confirm_destructive(
                                Some(b),
                                tr(loc, "备份并应用 .pacnew", "Backup & Apply .pacnew"),
                                &body,
                                tr(loc, "备份并鉴权应用", "Backup & Apply"),
                                move || {
                                    if busy_run.get() {
                                        return;
                                    }
                                    busy_run.set(true);
                                    if let Some(rr) = rerender_run.borrow().as_ref().and_then(|w| w.upgrade()) {
                                        rr();
                                    }
                                    meta_run.remove_css_class("error");
                                    meta_run.set_text(tr(
                                        loc,
                                        "正在备份现行配置与 .pacnew 并请求管理员鉴权应用…",
                                        "Backing up live config and .pacnew, then requesting Polkit authorization...",
                                    ));
                                    let busy_done = Rc::clone(&busy_run);
                                    let meta_done = meta_run.clone();
                                    let coord_done = coord_run.clone();
                                    let hooks_done = hooks_run.clone();
                                    let scan_done = scan_run.clone();
                                    let rerender_done = Rc::clone(&rerender_run);
                                    let dp_done = dp_run.clone();
                                    coord_run.spawn_scoped(
                                        &rt_run,
                                        async move {
                                            apply_pacnew_via_polkit(&pac_bg)
                                                .await
                                                .map_err(classify_polkit_error)
                                        },
                                        move |res| {
                                            busy_done.set(false);
                                            if let Some(rr) = rerender_done.borrow().as_ref().and_then(|w| w.upgrade()) {
                                                rr();
                                            }
                                            match res {
                                                Ok(baks) => {
                                                    dp_done.set_visible(false);
                                                    hooks_done.trigger_refresh_editor_catalog();
                                                    hooks_done.trigger_refresh_backup_archive();
                                                    if let Some(scan_rc) = scan_done.upgrade()
                                                        && let Some(ref f) = *scan_rc.borrow()
                                                    {
                                                        f(false);
                                                    }
                                                    let msg = if loc.is_zh() {
                                                        format!(
                                                            "已留存 {} 份备份并成功应用 .pacnew 配置。",
                                                            baks.len()
                                                        )
                                                    } else {
                                                        format!(
                                                            "Saved {} backup(s) and applied .pacnew cleanly.",
                                                            baks.len()
                                                        )
                                                    };
                                                    meta_done.remove_css_class("error");
                                                    meta_done.set_text(&msg);
                                                    coord_done.toast(&msg);
                                                }
                                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                                    let msg = match loc {
                                                        UiLocale::ZhCn => format!(
                                                            "已取消管理员鉴权或受安全策略保护，配置文件未改动：{detail}"
                                                        ),
                                                        UiLocale::EnUs => format!(
                                                            "Polkit cancelled or blocked by safety policy; files unchanged: {detail}"
                                                        ),
                                                    };
                                                    meta_done.set_text(&msg);
                                                    coord_done.toast(&msg);
                                                }
                                                Err(PolkitOpError::Failed(detail)) => {
                                                    meta_done.add_css_class("error");
                                                    let msg = match loc {
                                                        UiLocale::ZhCn => format!(
                                                            "应用 .pacnew 配置失败：{detail}"
                                                        ),
                                                        UiLocale::EnUs => format!(
                                                            "Failed applying .pacnew file: {detail}"
                                                        ),
                                                    };
                                                    meta_done.set_text(&msg);
                                                    coord_done.toast(&msg);
                                                }
                                            }
                                        },
                                    );
                                },
                            );
                        });
                    }
                    btn_box.append(&btn_apply);
                }

                let btn_remove = make_pill_button(tr(loc, "备份并清理", "Backup & Remove"), false);
                btn_remove.add_css_class("nd-action-danger");
                let rm_a11y = if loc.is_zh() {
                    format!("备份并清理 {pac_disp}")
                } else {
                    format!("Backup and remove {pac_disp}")
                };
                btn_remove.update_property(&[gtk4::accessible::Property::Label(&rm_a11y)]);
                if rt.read_only_mode {
                    btn_remove.set_sensitive(false);
                    btn_remove.set_tooltip_text(Some(ro_tip));
                } else if entry.requires_root_read {
                    btn_remove.set_sensitive(false);
                    btn_remove.set_tooltip_text(Some(tr(
                        loc,
                        "需要管理员读取权限后方可先备份再移除",
                        "Requires root read access before safe backup and removal",
                    )));
                } else if is_busy {
                    btn_remove.set_sensitive(false);
                    btn_remove.set_tooltip_text(Some(action_busy_tip));
                } else {
                    let pac_p = entry.pac_path.clone();
                    let rt_c = rt.clone();
                    let coord_c = coord_p.clone();
                    let busy_c = Rc::clone(&busy_r);
                    let meta_c = meta_w.clone();
                    let hooks_c = hooks_p.clone();
                    let scan_c = scan_slot_weak.clone();
                    let rerender_c = Rc::clone(&self_render_inner);
                    let dp_c = dp.clone();
                    btn_remove.connect_clicked(move |b| {
                        if rt_c.read_only_mode || busy_c.get() {
                            return;
                        }
                        let body = if loc.is_zh() {
                            format!(
                                "将先备份 {} 至本地配置备份目录，再通过管理员鉴权安全移除该冗余文件。是否继续？",
                                pac_p.display()
                            )
                        } else {
                            format!(
                                "Back up {} to $XDG_STATE_HOME/niridesk/config-backups/ and remove it via Polkit?",
                                pac_p.display()
                            )
                        };
                        let pac_bg = pac_p.clone();
                        let rt_run = rt_c.clone();
                        let coord_run = coord_c.clone();
                        let busy_run = Rc::clone(&busy_c);
                        let meta_run = meta_c.clone();
                        let hooks_run = hooks_c.clone();
                        let scan_run = scan_c.clone();
                        let rerender_run = Rc::clone(&rerender_c);
                        let dp_run = dp_c.clone();
                        confirm_destructive(
                            Some(b),
                            tr(loc, "备份并清理更新残留文件", "Backup & Remove Residual File"),
                            &body,
                            tr(loc, "备份并清理", "Backup & Remove"),
                            move || {
                                if busy_run.get() {
                                    return;
                                }
                                busy_run.set(true);
                                if let Some(rr) = rerender_run.borrow().as_ref().and_then(|w| w.upgrade()) {
                                    rr();
                                }
                                meta_run.remove_css_class("error");
                                meta_run.set_text(tr(
                                    loc,
                                    "正在备份冗余文件并请求管理员鉴权移除…",
                                    "Backing up residual file and requesting Polkit removal...",
                                ));
                                let busy_done = Rc::clone(&busy_run);
                                let meta_done = meta_run.clone();
                                let coord_done = coord_run.clone();
                                let hooks_done = hooks_run.clone();
                                let scan_done = scan_run.clone();
                                let rerender_done = Rc::clone(&rerender_run);
                                let dp_done = dp_run.clone();
                                coord_run.spawn_scoped(
                                    &rt_run,
                                    async move {
                                        remove_pac_file_via_polkit(&pac_bg)
                                            .await
                                            .map_err(classify_polkit_error)
                                    },
                                    move |res| {
                                        busy_done.set(false);
                                        if let Some(rr) = rerender_done.borrow().as_ref().and_then(|w| w.upgrade()) {
                                            rr();
                                        }
                                        match res {
                                            Ok(_) => {
                                                dp_done.set_visible(false);
                                                hooks_done.trigger_refresh_editor_catalog();
                                                hooks_done.trigger_refresh_backup_archive();
                                                if let Some(scan_rc) = scan_done.upgrade()
                                                    && let Some(ref f) = *scan_rc.borrow()
                                                {
                                                    f(false);
                                                }
                                                let msg = tr(
                                                    loc,
                                                    "已完成本地备份并清理残留文件。",
                                                    "Backed up and removed residual file.",
                                                );
                                                meta_done.remove_css_class("error");
                                                meta_done.set_text(msg);
                                                coord_done.toast(msg);
                                            }
                                            Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                                let msg = match loc {
                                                    UiLocale::ZhCn => format!(
                                                        "已取消管理员鉴权或受安全限制，文件未删除：{detail}"
                                                    ),
                                                    UiLocale::EnUs => format!(
                                                        "Polkit cancelled or permission denied; file untouched: {detail}"
                                                    ),
                                                };
                                                meta_done.set_text(&msg);
                                                coord_done.toast(&msg);
                                            }
                                            Err(PolkitOpError::Failed(detail)) => {
                                                meta_done.add_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("清理残留文件失败：{detail}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Failed removing residual file: {detail}")
                                                    }
                                                };
                                                meta_done.set_text(&msg);
                                                coord_done.toast(&msg);
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }
                btn_box.append(&btn_remove);

                row.append(&col);
                row.append(&btn_box);
                pac_list.append(&row);
            }
            lb.append(&pac_list);
        });
        *self_render_slot.borrow_mut() = Some(Rc::downgrade(&render_rc));
        render_rc
    };

    let trigger_scan: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_s = coord.clone();
        let rep_r = Rc::clone(&report_state);
        let err_r = Rc::clone(&scan_error);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&op_busy);
        let r_fn = Rc::clone(&render_pacnew);
        let btn_s = scan_btn.clone();

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            btn_s.set_sensitive(false);
            let rep_done = Rc::clone(&rep_r);
            let err_done = Rc::clone(&err_r);
            let probed_done = Rc::clone(&probed_r);
            let busy_done = Rc::clone(&busy_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done = btn_s.clone();
            let coord_done = coord_s.clone();

            coord_s.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(scan_pac_files)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |scan_res| {
                    btn_done.set_sensitive(!busy_done.get());
                    probed_done.set(true);
                    match scan_res {
                        Ok(report) => {
                            *err_done.borrow_mut() = None;
                            *rep_done.borrow_mut() = report;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已完成 /etc pacnew 与 pacsave 扫描。",
                                    "Completed /etc .pacnew and .pacsave scan.",
                                ));
                            }
                        }
                        Err(join_err) => {
                            *err_done.borrow_mut() = Some(join_err.clone());
                            r_done();
                            let msg = match loc {
                                UiLocale::ZhCn => format!("扫描 /etc 失败：{join_err}"),
                                UiLocale::EnUs => format!("Failed scanning /etc: {join_err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    *trigger_scan_slot.borrow_mut() = Some(Rc::clone(&trigger_scan));
    {
        let slot_clear = Rc::clone(&trigger_scan_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let ts = Rc::clone(&trigger_scan);
        scan_btn.connect_clicked(move |_| ts(true));
    }
    trigger_scan(false);

    card
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_audit_item(layer_index: u8, severity: AuditSeverity, detail_en: &str) -> HealthAuditItem {
        HealthAuditItem {
            layer_index,
            layer_zh: "系统诊断层".into(),
            layer_en: "Diagnostic Layer".into(),
            title_zh: "组件检查".into(),
            title_en: "Component Check".into(),
            severity,
            detail_zh: "详情".into(),
            detail_en: detail_en.into(),
            hint_zh: String::new(),
            hint_en: String::new(),
        }
    }

    #[test]
    fn non_ok_audit_rows_expose_finding_aware_jump_targets_and_pure_copy() {
        let ok_item = mk_audit_item(
            6,
            AuditSeverity::Ok,
            "ZRAM: active, THP: madvise, pending .pacnew/.pacsave: 0",
        );
        assert_eq!(audit_row_jump_target(&ok_item), None);

        let cases = [
            (
                6,
                AuditSeverity::Warn,
                "ZRAM: active, THP: madvise, pending .pacnew/.pacsave: 1",
                (StudioTab::ConfigsAudit, "pacnew-resolver"),
            ),
            (
                6,
                AuditSeverity::Warn,
                "ZRAM: active, THP: always, pending .pacnew/.pacsave: 0",
                (StudioTab::ConfigsAudit, "kernel-tunables"),
            ),
            (
                6,
                AuditSeverity::Warn,
                "ZRAM: inactive, THP: madvise, pending .pacnew/.pacsave: 0",
                (StudioTab::StorageServices, "storage-zram-maint"),
            ),
            (
                7,
                AuditSeverity::Error,
                "Niri guards: invalid (custom-window-rules.kdl), Session env: not configured",
                (StudioTab::NotificationsKeybinds, "niri-window-rules"),
            ),
        ];

        for (layer, sev, detail, expected) in cases {
            let item = mk_audit_item(layer, sev, detail);
            let target = audit_row_jump_target(&item).expect("non-OK row must have jump button");
            assert_eq!(target, expected);
            for loc in UiLocale::ALL {
                let tip = deep_link_destination_label(target.0, target.1, loc);
                validate_single_language_copy(loc, tip).unwrap();
                validate_single_language_copy(loc, tr(loc, "前往处理", "Open")).unwrap();
            }
        }
    }
}
