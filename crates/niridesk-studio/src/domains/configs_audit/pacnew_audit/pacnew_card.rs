//! Card `"pacnew-resolver"` — bounded `/etc` scanner, collapsible unified diff inspector,
//! and refresh lifecycle wiring. Per-entry row widgets live in [`super::pacnew_rows`].

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PacScanReport, scan_pac_files};

use super::super::{BoolTriggerSlot, ConfigsAuditHooks};
use super::helpers::{PAC_ERROR_MAX_CHARS, format_pac_count_badge, sanitize_pacnew_display_text};
use super::pacnew_rows::build_pacnew_entry_row;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_empty_state, build_list, build_section_card,
    clear_box_children, configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

pub(super) type WeakRenderSlot = Rc<RefCell<Option<Weak<dyn Fn()>>>>;
pub(super) type WeakScanSlot = Weak<RefCell<Option<Rc<dyn Fn(bool)>>>>;

/// Shared handles passed into [`build_pacnew_entry_row`] for diff preview and Polkit actions.
pub(super) struct PacnewRowCtx {
    pub rt: StudioRuntime,
    pub coord: DomainCoordinator,
    pub hooks: ConfigsAuditHooks,
    pub busy: Rc<Cell<bool>>,
    pub meta_lbl: gtk4::Label,
    pub diff_panel: gtk4::Box,
    pub diff_target_lbl: gtk4::Label,
    pub diff_note_lbl: gtk4::Label,
    pub diff_buffer: gtk4::TextBuffer,
    pub diff_scroll: gtk4::ScrolledWindow,
    pub scan_slot_weak: WeakScanSlot,
    pub rerender_slot: WeakRenderSlot,
    pub loc: UiLocale,
    pub ro_tip: &'static str,
    pub action_busy_tip: &'static str,
}

/// Build Card `"pacnew-resolver"` (Arch `.pacnew`/`.pacsave` Scanner & Safe Diff Resolver).
pub(in super::super) fn build_pacnew_resolver_card(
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
        // Weak ref breaks the `diff_panel -> diff_hdr -> btn_close_diff -> closure -> diff_panel` cycle.
        let dp = diff_panel.downgrade();
        btn_close_diff.connect_clicked(move |_| {
            if let Some(dp) = dp.upgrade() {
                dp.set_visible(false);
            }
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
        // Weak ref breaks `scan_btn -> connect_clicked -> trigger_scan -> render_pacnew -> scan_btn`.
        let scan_btn_w = scan_btn.downgrade();
        let dp = diff_panel;
        let dt_lbl = diff_target_lbl;
        let dn_lbl = diff_note_lbl;
        let d_buf = diff_buffer;
        let d_sc = diff_scroll;
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let hooks_p = hooks.clone();
        let scan_slot_weak = weak_scan_slot.clone();
        let self_render_slot: WeakRenderSlot = Rc::new(RefCell::new(None));
        let self_render_inner = Rc::clone(&self_render_slot);

        let render_rc: Rc<dyn Fn()> = Rc::new(move || {
            clear_box_children(&lb);
            let is_busy = busy_r.get();
            if let Some(sb) = scan_btn_w.upgrade() {
                sb.set_sensitive(!is_busy);
            }

            if !probed_r.get() {
                set_badge_state(&cnt_b, BadgeKind::Neutral, tr(loc, "扫描中…", "Scanning..."));
                return;
            }

            if let Some(ref err_msg) = *err_ref.borrow() {
                dp.set_visible(false);
                set_badge_state(&cnt_b, BadgeKind::Err, tr(loc, "扫描失败", "Scan Failed"));
                meta_w.add_css_class("error");
                let safe_err = sanitize_pacnew_display_text(err_msg, PAC_ERROR_MAX_CHARS);
                let summary = match loc {
                    UiLocale::ZhCn => format!("扫描 /etc 失败，无法确认是否存在残留配置：{safe_err}"),
                    UiLocale::EnUs => format!("Failed scanning /etc for .pacnew/.pacsave files: {safe_err}"),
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

            let ctx = PacnewRowCtx {
                rt: rt.clone(),
                coord: coord_p.clone(),
                hooks: hooks_p.clone(),
                busy: Rc::clone(&busy_r),
                meta_lbl: meta_w.clone(),
                diff_panel: dp.clone(),
                diff_target_lbl: dt_lbl.clone(),
                diff_note_lbl: dn_lbl.clone(),
                diff_buffer: d_buf.clone(),
                diff_scroll: d_sc.clone(),
                scan_slot_weak: scan_slot_weak.clone(),
                rerender_slot: Rc::clone(&self_render_inner),
                loc,
                ro_tip,
                action_busy_tip: tr(loc, "正在执行另一项操作，请稍候", "Another operation is in progress"),
            };
            let pac_list = build_list();
            for entry in &rep.entries {
                pac_list.append(&build_pacnew_entry_row(entry, is_busy, &ctx));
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
        // Weak ref breaks `scan_btn -> connect_clicked -> trigger_scan -> scan_btn`.
        let btn_s = scan_btn.downgrade();

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            if let Some(sb) = btn_s.upgrade() {
                sb.set_sensitive(false);
            }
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
                    if let Some(sb) = btn_done.upgrade() {
                        sb.set_sensitive(!busy_done.get());
                    }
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
                            let safe_err =
                                sanitize_pacnew_display_text(&join_err, PAC_ERROR_MAX_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("扫描 /etc 失败：{safe_err}"),
                                UiLocale::EnUs => format!("Failed scanning /etc: {safe_err}"),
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
