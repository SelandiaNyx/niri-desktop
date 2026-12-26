//! One-click safe full system upgrade strip (with optional Snapper pre-upgrade snapshot)
//! inside card `"pkg-repo-search"`.
//!
//! - **Owns**: building and wiring the upgrade strip (`upgrade_btn`, `snapper_sw`, and
//!   collapsible outcome/log area) plus dispatching `run_safe_system_upgrade_via_polkit`.
//! - **Does NOT own**: live repository search (`search_section`), Polkit implementation
//!   (`niridesk-sys`), or package sync hook registration (`shared`).
//! - **Lifecycle invariant**: signal closures and async callbacks hold only `glib::WeakRef`
//!   handles to sibling widgets (`snapper_sw`, `upgrade_outcome_box`, `upgrade_btn`) to
//!   avoid strong GTK reference cycles; untrusted snapshot IDs and log tails are sanitized
//!   for display only.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::run_safe_system_upgrade_via_polkit;

use super::helpers::{
    format_upgrade_result_banner, sanitize_snapshot_id_display, sanitize_upgrade_log_tail,
};
use super::super::super::shared::{
    AppControlShared, DomainSyncHooks, sync_after_package_mutation, toast_polkit_package_error,
};
use crate::domains::packages_security::shared::confirm_suggested_action;
use crate::domains::{DomainCoordinator, clear_box_children, confirm_destructive, safe_icon, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) fn build_upgrade_strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let upgrade_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    upgrade_strip.add_css_class("nd-inset");

    let upg_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let upg_icon = safe_icon(
        Some("software-update-available-symbolic"),
        "emblem-system-symbolic",
    );
    upg_icon.set_pixel_size(24);
    upg_icon.set_valign(gtk4::Align::Center);
    upg_top.append(&upg_icon);

    let upg_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    upg_col.set_hexpand(true);
    let upg_title = gtk4::Label::new(Some(tr(
        loc,
        "一键安全全系统更新",
        "One-Click Safe System Upgrade",
    )));
    upg_title.add_css_class("nd-row-title");
    upg_title.set_halign(gtk4::Align::Start);

    let upg_desc = gtk4::Label::new(Some(tr(
        loc,
        "通过 Polkit 执行完整系统同步更新；若已配置 Snapper 根卷，将优先自动留存回滚快照。",
        "Performs a full pacman system upgrade via Polkit; automatically snapshots root via Snapper first when configured.",
    )));
    upg_desc.add_css_class("nd-caption");
    upg_desc.set_halign(gtk4::Align::Start);
    upg_desc.set_wrap(true);
    upg_desc.set_xalign(0.0);
    upg_col.append(&upg_title);
    upg_col.append(&upg_desc);
    upg_top.append(&upg_col);

    let upgrade_btn = gtk4::Button::with_label(tr(loc, "安全全系统更新", "Safe System Upgrade"));
    upgrade_btn.add_css_class("nd-action-primary");
    upgrade_btn.set_valign(gtk4::Align::Center);
    set_pointer(&upgrade_btn);
    if runtime.read_only_mode {
        upgrade_btn.set_sensitive(false);
        upgrade_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    upg_top.append(&upgrade_btn);
    upgrade_strip.append(&upg_top);

    let snap_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let snap_lbl = gtk4::Label::new(Some(tr(
        loc,
        "更新前自动创建 Snapper 快照",
        "Create Snapper snapshot before upgrade",
    )));
    snap_lbl.add_css_class("nd-caption");
    snap_lbl.set_halign(gtk4::Align::Start);
    snap_lbl.set_hexpand(true);

    let snapper_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    snapper_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        snap_lbl.upcast_ref(),
    ])]);
    set_pointer(&snapper_sw);
    if runtime.read_only_mode {
        snapper_sw.set_sensitive(false);
    }
    snap_row.append(&snap_lbl);
    snap_row.append(&snapper_sw);
    upgrade_strip.append(&snap_row);

    let upgrade_outcome_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    upgrade_outcome_box.set_visible(false);
    upgrade_strip.append(&upgrade_outcome_box);

    wire_upgrade_button(
        &upgrade_btn,
        &snapper_sw,
        &upgrade_outcome_box,
        runtime,
        coord,
        shared,
        hooks,
        loc,
    );

    upgrade_strip
}

// Single internal call site (`upgrade_strip.rs`); wires 8 distinct widget/runtime/hook handles into the upgrade click handler.
#[allow(clippy::too_many_arguments)]
fn wire_upgrade_button(
    upgrade_btn: &gtk4::Button,
    snapper_sw: &gtk4::Switch,
    upgrade_outcome_box: &gtk4::Box,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let rt_c = runtime.clone();
    let coord_c = coord.clone();
    let shared_c = shared.clone();
    let hooks_c = hooks.clone();
    let sw_w = snapper_sw.downgrade();
    let out_w = upgrade_outcome_box.downgrade();

    upgrade_btn.connect_clicked(move |btn| {
        if rt_c.read_only_mode {
            return;
        }
        if shared_c.pkg_op_busy.get() {
            coord_c.toast(tr(
                loc,
                "当前已有软件包维护任务正在执行，请稍候完成。",
                "Another package operation is already running; please wait.",
            ));
            return;
        }
        let want_snap = sw_w.upgrade().is_some_and(|sw| sw.is_active());
        let heading = tr(loc, "执行安全全系统更新？", "Run Safe System Upgrade?");
        let body = if want_snap {
            tr(
                loc,
                "将先尝试通过 Polkit 创建 Snapper 根卷快照，再同步更新整个 Arch 系统软件包。",
                "Requests Polkit authorization to create a pre-upgrade Snapper root snapshot (if configured) and run a full pacman system upgrade.",
            )
        } else {
            tr(
                loc,
                "已关闭更新前快照，将直接通过 Polkit 同步更新整个 Arch 系统软件包。",
                "Snapshot before upgrade is toggled off; requests Polkit authorization to run a full pacman system upgrade.",
            )
        };

        let btn_run = btn.downgrade();
        let sw_run = sw_w.clone();
        let out_run = out_w.clone();
        let rt_run = rt_c.clone();
        let coord_run = coord_c.clone();
        let shared_run = shared_c.clone();
        let hooks_run = hooks_c.clone();

        let go = move || {
            if shared_run.pkg_op_busy.replace(true) {
                coord_run.toast(tr(
                    loc,
                    "当前已有软件包维护任务正在执行，请稍候完成。",
                    "Another package operation is already running; please wait.",
                ));
                return;
            }
            if let Some(b) = btn_run.upgrade() {
                b.set_sensitive(false);
                b.set_label(tr(loc, "更新中…", "Upgrading…"));
            }
            if let Some(sw) = sw_run.upgrade() {
                sw.set_sensitive(false);
            }
            if let Some(out) = out_run.upgrade() {
                clear_box_children(&out);
                let prog_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在执行系统快照与 pacman 全量同步更新，请稍候…",
                    "Running pre-upgrade snapshot and full pacman system upgrade...",
                )));
                prog_lbl.add_css_class("nd-caption");
                prog_lbl.set_halign(gtk4::Align::Start);
                out.append(&prog_lbl);
                out.set_visible(true);
            }

            let btn_done = btn_run.clone();
            let sw_done = sw_run.clone();
            let out_done = out_run.clone();
            let rt_done = rt_run.clone();
            let coord_done = coord_run.clone();
            let shared_done = shared_run.clone();
            let hooks_done = hooks_run.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move { run_safe_system_upgrade_via_polkit(want_snap).await },
                move |res| {
                    shared_done.pkg_op_busy.set(false);
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(!rt_done.read_only_mode);
                        b.set_label(tr(loc, "安全全系统更新", "Safe System Upgrade"));
                    }
                    if let Some(sw) = sw_done.upgrade() {
                        sw.set_sensitive(!rt_done.read_only_mode);
                    }
                    let Some(out_done) = out_done.upgrade() else {
                        return;
                    };
                    clear_box_children(&out_done);

                    match res {
                        Ok(outcome) => {
                            render_upgrade_outcome(&out_done, &outcome, loc);
                            let banner = format_upgrade_result_banner(&outcome, loc);
                            coord_done.toast(&banner);
                            sync_after_package_mutation(
                                &rt_done,
                                &coord_done,
                                &shared_done,
                                &hooks_done,
                                loc,
                                outcome.success,
                            );
                        }
                        Err(err) => {
                            out_done.set_visible(false);
                            toast_polkit_package_error(
                                &coord_done,
                                &err,
                                "系统更新",
                                "upgrade system",
                                loc,
                            );
                        }
                    }
                },
            );
        };

        if want_snap {
            confirm_suggested_action(
                Some(btn),
                heading,
                body,
                tr(loc, "授权更新", "Upgrade System"),
                go,
            );
        } else {
            confirm_destructive(
                Some(btn),
                heading,
                body,
                tr(loc, "授权更新", "Upgrade System"),
                go,
            );
        }
    });
}

fn render_upgrade_outcome(
    out_done: &gtk4::Box,
    outcome: &niridesk_sys::PackageOpOutcome,
    loc: UiLocale,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    if let Some(snap_id) = sanitize_snapshot_id_display(outcome.snapshot_created.as_deref()) {
        let snap_badge_txt = format!("Snapper #{snap_id}");
        let snap_badge = gtk4::Label::new(Some(&snap_badge_txt));
        snap_badge.add_css_class("nd-badge");
        snap_badge.add_css_class("nd-badge-ok");
        snap_badge.add_css_class("nd-user-content");
        row.append(&snap_badge);
    }
    let banner = format_upgrade_result_banner(outcome, loc);
    let banner_lbl = gtk4::Label::new(Some(&banner));
    banner_lbl.add_css_class("nd-caption");
    banner_lbl.set_halign(gtk4::Align::Start);
    banner_lbl.set_wrap(true);
    banner_lbl.set_xalign(0.0);
    row.append(&banner_lbl);
    out_done.append(&row);

    let safe_tail = sanitize_upgrade_log_tail(&outcome.output_tail);
    if !safe_tail.is_empty() {
        let exp = gtk4::Expander::builder()
            .label(tr(loc, "查看更新输出日志", "View Upgrade Output"))
            .expanded(!outcome.success)
            .build();
        let tail_lbl = gtk4::Label::new(Some(&safe_tail));
        tail_lbl.add_css_class("nd-caption");
        tail_lbl.add_css_class("nd-tabular");
        tail_lbl.add_css_class("nd-user-content");
        tail_lbl.set_halign(gtk4::Align::Start);
        tail_lbl.set_xalign(0.0);
        tail_lbl.set_selectable(true);
        let sc = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(150)
            .hexpand(true)
            .child(&tail_lbl)
            .build();
        exp.set_child(Some(&sc));
        out_done.append(&exp);
    }
    out_done.set_visible(true);
}
