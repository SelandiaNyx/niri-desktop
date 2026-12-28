//! Full system upgrade controls. Preview the requested protection and available
//! updates on workers before confirmation. Keep the application alive only during
//! an authorized write, and never restore focus to stale or detached controls.

use super::super::super::shared::{AppControlShared, DomainSyncHooks, sync_after_package_mutation};
use super::helpers::{
    format_upgrade_result_banner, sanitize_snapshot_id_display, sanitize_upgrade_log_tail,
};
use crate::domains::packages_security::package_actions::{acquire, message};
use crate::domains::{DomainCoordinator, clear_box_children, safe_icon, set_pointer};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemUpgradePlan, preview_system_upgrade};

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
    let upg_title = gtk4::Label::new(Some(tr(loc, "系统更新", "Full system upgrade")));
    upg_title.add_css_class("nd-row-title");
    upg_title.set_halign(gtk4::Align::Start);

    let upg_desc = gtk4::Label::new(Some(tr(
        loc,
        "先联网核对更新清单，确认后再授权。开启快照保护时，必须先成功创建根快照。",
        "Check repositories online before authorizing. When protection is on, a verified root snapshot is required.",
    )));
    upg_desc.add_css_class("nd-caption");
    upg_desc.set_halign(gtk4::Align::Start);
    upg_desc.set_wrap(true);
    upg_desc.set_xalign(0.0);
    upg_col.append(&upg_title);
    upg_col.append(&upg_desc);
    upg_top.append(&upg_col);

    let upgrade_btn = gtk4::Button::with_label(review_label(loc));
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
        snap_lbl.upcast_ref()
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

    let ui = UpgradeUi {
        button: upgrade_btn.downgrade(),
        protection: snapper_sw.downgrade(),
        output: upgrade_outcome_box.downgrade(),
        runtime: runtime.clone(),
        coord: coord.clone(),
        shared: shared.clone(),
        hooks: hooks.clone(),
        loc,
    };
    upgrade_btn.connect_clicked(move |_| ui.preview());
    upgrade_strip
}

fn review_label(loc: UiLocale) -> &'static str {
    tr(loc, "核对系统更新", "Review upgrade")
}

#[derive(Clone)]
struct UpgradeUi {
    button: glib::WeakRef<gtk4::Button>,
    protection: glib::WeakRef<gtk4::Switch>,
    output: glib::WeakRef<gtk4::Box>,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    shared: AppControlShared,
    hooks: DomainSyncHooks,
    loc: UiLocale,
}

impl UpgradeUi {
    fn busy(&self, progress: Option<&str>) {
        let enabled = !self.runtime.read_only_mode && progress.is_none();
        if let Some(button) = self.button.upgrade() {
            button.set_sensitive(enabled);
            button.set_label(progress.unwrap_or_else(|| review_label(self.loc)));
        }
        if let Some(switch) = self.protection.upgrade() {
            switch.set_sensitive(enabled);
        }
    }

    fn host(&self) -> Option<gtk4::Window> {
        self.button
            .upgrade()
            .filter(|b| b.is_mapped())?
            .root()?
            .downcast::<gtk4::Window>()
            .ok()
    }

    fn report(&self, msg: &str) {
        if let Some(output) = self.output.upgrade() {
            clear_box_children(&output);
            let label = gtk4::Label::new(Some(msg));
            label.add_css_class("nd-caption");
            label.set_wrap(true);
            label.set_xalign(0.0);
            output.append(&label);
            output.set_visible(true);
        }
    }

    fn preview(&self) {
        let Some(switch) = self.protection.upgrade() else {
            return;
        };
        let Some(guard) = acquire(&self.runtime, &self.coord, self.loc) else {
            return;
        };
        let protect = switch.is_active();
        let ui = self.clone();
        self.busy(Some(tr(self.loc, "核对中…", "Checking…")));
        self.report(tr(
            self.loc,
            "正在核对快照选项与可用更新…",
            "Checking snapshot settings and available updates…",
        ));
        self.coord.spawn_scoped(
            &self.runtime,
            preview_system_upgrade(protect),
            move |result| {
                drop(guard);
                ui.busy(None);
                if let Some(output) = ui.output.upgrade() {
                    output.set_visible(false);
                }
                let Some(window) = ui.host() else { return };
                match result {
                    Ok(plan) => {
                        let generation = ui.coord.generation();
                        super::upgrade_review::choose(&window, plan, ui.loc, move |plan| {
                            if ui.coord.generation() == generation
                                && ui
                                    .protection
                                    .upgrade()
                                    .is_some_and(|sw| sw.is_active() == protect)
                            {
                                ui.apply(plan);
                            }
                        });
                    }
                    Err(err) => ui.report(&message(ui.loc, &err)),
                }
            },
        );
    }

    fn apply(&self, plan: SystemUpgradePlan) {
        let Some(window) = self.host() else { return };
        let Some(guard) = acquire(&self.runtime, &self.coord, self.loc) else {
            return;
        };
        let hold = window.application().map(|app| app.hold());
        self.busy(Some(tr(self.loc, "更新中…", "Upgrading…")));
        self.report(tr(
            self.loc,
            "正在处理系统更新，请稍候…",
            "Processing the system upgrade…",
        ));
        let ui = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, plan.apply_via_polkit(), move |result| {
                let _hold = hold;
                drop(guard);
                ui.busy(None);
                let succeeded = result.as_ref().is_ok_and(|outcome| outcome.success);
                match result {
                    Ok(outcome) => {
                        if let Some(output) = ui.output.upgrade() {
                            clear_box_children(&output);
                            render_upgrade_outcome(&output, &outcome, ui.loc);
                        }
                        ui.coord
                            .toast(&format_upgrade_result_banner(&outcome, ui.loc));
                    }
                    Err(err) => {
                        let mut text = message(ui.loc, &err.reason);
                        if let Some(id) = err.snapshot_created {
                            let saved = tr(ui.loc, "已保留根快照", "Root snapshot retained");
                            text = format!("{saved} #{id}  ·  {text}");
                        }
                        ui.report(&text);
                        ui.coord.toast(&text);
                    }
                }
                // A failed transaction may have changed part of the local state.
                sync_after_package_mutation(
                    &ui.runtime,
                    &ui.coord,
                    &ui.shared,
                    &ui.hooks,
                    ui.loc,
                    succeeded,
                );
            });
    }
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
        tail_lbl.set_wrap(true);
        tail_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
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
