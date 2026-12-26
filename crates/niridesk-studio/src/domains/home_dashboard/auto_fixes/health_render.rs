//! Home Health Strip rendering, Hero Health Badge pill wrapper, async 7-layer audit re-runs,
//! and confirmed Polkit/PipeWire one-click remediation execution.
//!
//! - **Owns**: `HealthTileSyncFn`, `WirelessChipSyncFn`, `wrap_hero_health_badge`, `HealthCtx`,
//!   `render_health`, `rerun_health_audit`, and `run_fix`.
//! - **Does NOT own**: Pure audit classifiers/links (`classify_and_links.rs`) or `.pacnew`/wireless
//!   banner wiring (`autofix_strips.rs`).
//! - **Fault-isolation & safety boundaries**: Never invokes synchronous `systemctl` checks on the
//!   GTK main thread; every mutation runs through `confirm_action` and respects `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AuditSeverity, HealthAuditItem, SystemHealthAuditReport, SystemOpsError,
    WirelessBatterySnapshot, apply_audio_xrun_guard, apply_thp_mode_via_polkit,
    detect_installed_host_firewall, run_seven_layer_health_audit, toggle_host_firewall_via_polkit,
};

use super::classify_and_links::{
    HomeFix, classify_audit_fix, deep_link_destination_label, deep_link_for_audit_item, fix_copy,
    resolve_health_jump_targets, sanitize_copy,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, confirm_action,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Per-context firewall probe dedup/generation guard keyed by `HealthCtx::firewall_backend_present`
/// (GTK main thread only; dead `Weak` entries are pruned on every access).
type FwProbeEntry = (Weak<Cell<Option<bool>>>, bool, u64);
thread_local! {
    static FW_PROBE_GUARDS: RefCell<Vec<FwProbeEntry>> = const { RefCell::new(Vec::new()) };
}

fn fw_probe_claim(key: &Rc<Cell<Option<bool>>>, force: bool) -> u64 {
    FW_PROBE_GUARDS.with(|cell| {
        let mut list = cell.borrow_mut();
        list.retain(|(w, _, _)| w.strong_count() > 0);
        if let Some((_, busy, g)) = list
            .iter_mut()
            .find(|(w, _, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(key)))
        {
            if *busy && !force { return 0; }
            *busy = true;
            *g = g.wrapping_add(1).max(1);
            return *g;
        }
        list.push((Rc::downgrade(key), true, 1));
        1
    })
}

fn fw_probe_finish(key: &Rc<Cell<Option<bool>>>, expected_gen: u64) -> bool {
    FW_PROBE_GUARDS.with(|cell| {
        let mut list = cell.borrow_mut();
        list.retain(|(w, _, _)| w.strong_count() > 0);
        match list.iter_mut().find(|(w, _, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(key))) {
            Some((_, busy, g)) if *busy && *g == expected_gen => { *busy = false; true }
            _ => false,
        }
    })
}

struct FwProbeLease(Rc<Cell<Option<bool>>>, u64);
impl FwProbeLease {
    fn finish(&self) -> bool { fw_probe_finish(&self.0, self.1) }
}
impl Drop for FwProbeLease {
    fn drop(&mut self) { let _ = fw_probe_finish(&self.0, self.1); }
}

/// Callback updating Card 2's `QuickTile::HealthBackup` status and smart destination target
/// without coupling widget structs.
pub(in crate::domains::home_dashboard) type HealthTileSyncFn =
    Rc<dyn Fn(bool, BadgeKind, &str, (StudioTab, &'static str))>;

/// Callback forwarding live wireless snapshots to Card 2's quick header chip.
pub(in crate::domains::home_dashboard) type WirelessChipSyncFn =
    Rc<dyn Fn(&WirelessBatterySnapshot)>;

/// Swap a `gtk4::Image` icon only to names the active icon theme can actually resolve, so a
/// sparse icon theme never shows a missing-glyph box (mirrors `safe_icon`).
pub(super) fn set_icon_safe(img: &gtk4::Image, preferred: &str, fallback: &str) {
    // Gate on `is_initialized_main_thread()` because GTK panics on worker/non-main test threads.
    if !gtk4::is_initialized_main_thread() {
        return;
    }
    let Some(display) = gdk4::Display::default() else {
        return;
    };
    let theme = gtk4::IconTheme::for_display(&display);
    if theme.has_icon(preferred) {
        img.set_icon_name(Some(preferred));
    } else if theme.has_icon(fallback) {
        img.set_icon_name(Some(fallback));
    }
}

/// Upgrade the plain Hero Health Badge label created by `build_domain_hero` into an interactive
/// pill button with pointer cursor and localized tooltip without touching `domains/mod.rs`.
pub(in crate::domains::home_dashboard) fn wrap_hero_health_badge(
    hero: &gtk4::Box,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Button {
    hero.remove(hero_badge);
    hero_badge.add_css_class("nd-badge-inline");
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    inner.append(hero_badge);
    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(12);
    arrow.add_css_class("nd-quick-tile-arrow");
    arrow.set_valign(gtk4::Align::Center);
    inner.append(&arrow);

    let btn = gtk4::Button::builder()
        .child(&inner)
        .valign(gtk4::Align::Center)
        .build();
    btn.add_css_class("nd-pill-btn");
    let tip = deep_link_destination_label(StudioTab::ConfigsAudit, "system-audit", loc);
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    set_pointer(&btn);
    hero.append(&btn);
    btn
}

/// Everything the health strip needs to re-render itself after an async audit or fix.
///
/// All GTK widget fields are stored as [`glib::WeakRef`] so cloning `HealthCtx` into signal
/// closures or async callbacks can never form strong GTK reference cycles.
#[derive(Clone)]
pub(super) struct HealthCtx {
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub loc: UiLocale,
    pub banner: glib::WeakRef<gtk4::Box>,
    pub summary_trigger: glib::WeakRef<gtk4::Button>,
    pub summary_icon: glib::WeakRef<gtk4::Image>,
    pub summary_lbl: glib::WeakRef<gtk4::Label>,
    pub review_btn: glib::WeakRef<gtk4::Button>,
    pub issues_box: glib::WeakRef<gtk4::Box>,
    pub rerun_btn: glib::WeakRef<gtk4::Button>,
    pub hero_badge: glib::WeakRef<gtk4::Label>,
    pub hero_badge_btn: glib::WeakRef<gtk4::Button>,
    pub top_target: Rc<Cell<(StudioTab, &'static str)>>,
    pub sync_health_tile: HealthTileSyncFn,
    pub refresh_pacnew: Rc<dyn Fn()>,
    pub firewall_backend_present: Rc<Cell<Option<bool>>>,
    pub last_report: Rc<RefCell<Option<SystemHealthAuditReport>>>,
    pub busy: Rc<Cell<bool>>,
}

fn health_counts(report: &SystemHealthAuditReport) -> (usize, usize) {
    let total = report.items.len();
    let ok = report
        .items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Ok)
        .count();
    (ok, total)
}

fn update_health_jump_affordances(
    ctx: &HealthCtx,
    top_target: (StudioTab, &'static str),
    show_review_btn: bool,
) {
    let loc = ctx.loc;
    ctx.top_target.set(top_target);
    let tip = deep_link_destination_label(top_target.0, top_target.1, loc);
    if let Some(trigger) = ctx.summary_trigger.upgrade() {
        trigger.set_tooltip_text(Some(tip));
    }
    if let Some(hero_btn) = ctx.hero_badge_btn.upgrade() {
        hero_btn.set_tooltip_text(Some(tip));
        hero_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    }
    if let Some(review_btn) = ctx.review_btn.upgrade() {
        review_btn.set_visible(show_review_btn);
        if show_review_btn {
            review_btn.set_tooltip_text(Some(tip));
            review_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    }
}

pub(super) fn render_health(ctx: &HealthCtx, report: Option<&SystemHealthAuditReport>) {
    let (Some(banner), Some(issues_box)) = (ctx.banner.upgrade(), ctx.issues_box.upgrade()) else {
        return;
    };
    let loc = ctx.loc;
    clear_box_children(&issues_box);
    for cls in ["ok", "warn", "pending"] {
        banner.remove_css_class(cls);
    }

    let Some(report) = report else {
        let audit_root = (StudioTab::ConfigsAudit, "system-audit");
        banner.add_css_class("pending");
        if let Some(icon) = ctx.summary_icon.upgrade() {
            set_icon_safe(&icon, "content-loading-symbolic", "emblem-synchronizing-symbolic");
        }
        if let Some(lbl) = ctx.summary_lbl.upgrade() {
            lbl.set_text(tr(
                loc,
                "整机体检尚未完成，点击右侧按钮立即开始",
                "Health check not finished yet. Run it now with the button on the right.",
            ));
        }
        if let Some(badge) = ctx.hero_badge.upgrade() {
            set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "等待体检", "Check Pending"));
        }
        update_health_jump_affordances(ctx, audit_root, false);
        (ctx.sync_health_tile)(false, BadgeKind::Neutral, tr(loc, "待体检", "Pending"), audit_root);
        issues_box.set_visible(false);
        return;
    };

    let (ok, total) = health_counts(report);
    let issues: Vec<&HealthAuditItem> = report
        .items
        .iter()
        .filter(|i| i.severity != AuditSeverity::Ok)
        .collect();
    let hero_txt = match loc {
        UiLocale::ZhCn => format!("{ok}/{total} 项体检通过"),
        UiLocale::EnUs => format!("{ok}/{total} Checks Passed"),
    };

    if issues.is_empty() {
        let audit_root = (StudioTab::ConfigsAudit, "system-audit");
        banner.add_css_class("ok");
        if let Some(icon) = ctx.summary_icon.upgrade() {
            set_icon_safe(&icon, "emblem-ok-symbolic", "emblem-default-symbolic");
        }
        let msg = match loc {
            UiLocale::ZhCn => format!("整机运行状态良好 · 全部 {total} 项核心体检通过"),
            UiLocale::EnUs => format!("Everything looks healthy · all {total} core checks passed"),
        };
        if let Some(lbl) = ctx.summary_lbl.upgrade() {
            lbl.set_text(&msg);
        }
        if let Some(badge) = ctx.hero_badge.upgrade() {
            set_badge_state(&badge, BadgeKind::Ok, &hero_txt);
        }
        update_health_jump_affordances(ctx, audit_root, false);
        (ctx.sync_health_tile)(false, BadgeKind::Ok, tr(loc, "状态良好", "Healthy"), audit_root);
        issues_box.set_visible(false);
        return;
    }

    let (top_target, tile_target) = resolve_health_jump_targets(&issues);
    let has_fw_issue = issues
        .iter()
        .any(|i| classify_audit_fix(i) == Some(HomeFix::HostFirewall));
    // Never invoke synchronous `detect_installed_host_firewall()` (`systemctl is-active`) on the
    // GTK main thread; reuse cached async probe state or schedule a single off-thread lookup.
    let firewall_backend_present = match ctx.firewall_backend_present.get() {
        Some(present) => present,
        None => {
            if has_fw_issue {
                let fw_gen = fw_probe_claim(&ctx.firewall_backend_present, false);
                if fw_gen != 0 {
                    let lease = FwProbeLease(Rc::clone(&ctx.firewall_backend_present), fw_gen);
                    let ctx_fw = ctx.clone();
                    ctx.coord.spawn_scoped(
                        &ctx.runtime,
                        async move {
                            tokio::task::spawn_blocking(|| detect_installed_host_firewall().is_some())
                                .await
                                .unwrap_or(false)
                        },
                        move |present| {
                            if !lease.finish() { return; }
                            ctx_fw.firewall_backend_present.set(Some(present));
                            let rep = ctx_fw.last_report.borrow().clone();
                            render_health(&ctx_fw, rep.as_ref());
                        },
                    );
                }
            }
            false
        }
    };
    let fixable = issues
        .iter()
        .filter(|i| match classify_audit_fix(i) {
            Some(HomeFix::HostFirewall) => firewall_backend_present,
            Some(_) => true,
            None => false,
        })
        .count();
    banner.add_css_class("warn");
    if let Some(icon) = ctx.summary_icon.upgrade() {
        set_icon_safe(&icon, "dialog-warning-symbolic", "emblem-important-symbolic");
    }
    let msg = match (loc, fixable) {
        (UiLocale::ZhCn, 0) => format!("发现 {} 项可优化，点击立即查看或前往处理", issues.len()),
        (UiLocale::ZhCn, f) => format!("发现 {} 项可优化，其中 {f} 项支持一键修复", issues.len()),
        (UiLocale::EnUs, 0) => format!("{} items could be improved. Click Review Now to inspect or fix.", issues.len()),
        (UiLocale::EnUs, f) => format!("{} items could be improved; {f} can be fixed in one click.", issues.len()),
    };
    if let Some(lbl) = ctx.summary_lbl.upgrade() {
        lbl.set_text(&msg);
    }
    if let Some(badge) = ctx.hero_badge.upgrade() {
        set_badge_state(&badge, BadgeKind::Warn, &hero_txt);
    }
    update_health_jump_affordances(ctx, top_target, true);
    let tile_txt = match loc {
        UiLocale::ZhCn => format!("{} 项待优化", issues.len()),
        UiLocale::EnUs => format!("{} To Review", issues.len()),
    };
    (ctx.sync_health_tile)(true, BadgeKind::Warn, &tile_txt, tile_target);
    issues_box.set_visible(true);

    for item in issues {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-autofix-row");

        let (sev_txt, sev_kind) = match item.severity {
            AuditSeverity::Error => (tr(loc, "异常", "Error"), BadgeKind::Err),
            _ => (tr(loc, "建议", "Advice"), BadgeKind::Warn),
        };
        let sev = gtk4::Label::new(None);
        set_badge_state(&sev, sev_kind, sev_txt);
        sev.set_valign(gtk4::Align::Center);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let title = gtk4::Label::new(Some(&sanitize_copy(item.title(loc.is_zh()), "系统组件健康检查", "Component Health Check", loc)));
        title.add_css_class("nd-nav-title");
        title.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title, 48);
        let raw_hint = item.hint(loc.is_zh());
        let body_src = if raw_hint.trim().is_empty() { item.detail(loc.is_zh()) } else { raw_hint };
        let body = gtk4::Label::new(Some(&sanitize_copy(body_src, "可前往详情页查看完整诊断信息", "Open details for the full diagnostic report", loc)));
        body.add_css_class("nd-caption");
        body.set_halign(gtk4::Align::Start);
        body.set_xalign(0.0);
        body.set_wrap(true);
        col.append(&title);
        col.append(&body);

        row.append(&sev);
        row.append(&col);

        let (tab, card) = deep_link_for_audit_item(item);
        let dest_tip = deep_link_destination_label(tab, card, loc);

        let fix = classify_audit_fix(item)
            .filter(|f| *f != HomeFix::HostFirewall || firewall_backend_present);
        if let Some(fix) = fix {
            let actions_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            actions_box.set_valign(gtk4::Align::Center);

            let inspect_btn = make_pill_button(tr(loc, "查看位置", "Inspect"), false);
            inspect_btn.set_tooltip_text(Some(dest_tip));
            inspect_btn.update_property(&[gtk4::accessible::Property::Label(dest_tip)]);
            let coord_c = ctx.coord.clone();
            inspect_btn.connect_clicked(move |_| coord_c.navigate_to(tab, card));

            let btn = gtk4::Button::with_label(tr(loc, "一键修复", "Fix It"));
            btn.add_css_class("nd-action-primary");
            set_pointer(&btn);
            if ctx.runtime.read_only_mode {
                btn.set_sensitive(false);
                btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                let ctx_c = ctx.clone();
                btn.connect_clicked(move |b| run_fix(&ctx_c, fix, b));
            }

            actions_box.append(&inspect_btn);
            actions_box.append(&btn);
            row.append(&actions_box);
        } else {
            let btn = make_pill_button(tr(loc, "前往处理", "Open"), false);
            btn.set_valign(gtk4::Align::Center);
            btn.set_tooltip_text(Some(dest_tip));
            btn.update_property(&[gtk4::accessible::Property::Label(dest_tip)]);
            let coord_c = ctx.coord.clone();
            btn.connect_clicked(move |_| coord_c.navigate_to(tab, card));
            row.append(&btn);
        }
        issues_box.append(&row);
    }
}

fn niri_dir_of(runtime: &StudioRuntime) -> std::path::PathBuf {
    runtime
        .niri_root_config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// Re-run the 7-layer audit and `.pacnew` scan off the UI thread (generation-scoped).
pub(super) fn rerun_health_audit(ctx: &HealthCtx, toast_on_done: bool) {
    if ctx.busy.replace(true) {
        return;
    }
    let loc = ctx.loc;
    if let Some(btn) = ctx.rerun_btn.upgrade() {
        btn.set_sensitive(false);
    }
    if let Some(review_btn) = ctx.review_btn.upgrade() {
        review_btn.set_visible(false);
    }
    if let Some(lbl) = ctx.summary_lbl.upgrade() {
        lbl.set_text(tr(loc, "正在进行整机体检…", "Running health check..."));
    }
    (ctx.refresh_pacnew)();
    let dir = niri_dir_of(&ctx.runtime);
    let fw_lease = FwProbeLease(
        Rc::clone(&ctx.firewall_backend_present),
        fw_probe_claim(&ctx.firewall_backend_present, true),
    );
    let ctx_done = ctx.clone();
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            let audit_f = tokio::time::timeout(Duration::from_secs(8), run_seven_layer_health_audit(&dir));
            let fw_f = tokio::task::spawn_blocking(|| detect_installed_host_firewall().is_some());
            let (audit_res, fw_res) = tokio::join!(audit_f, fw_f);
            (audit_res.ok(), fw_res.unwrap_or(false))
        },
        move |(report, fw_present)| {
            ctx_done.busy.set(false);
            if ctx_done.banner.upgrade().is_none() { return; }
            if let Some(btn) = ctx_done.rerun_btn.upgrade() { btn.set_sensitive(true); }
            if fw_lease.finish() { ctx_done.firewall_backend_present.set(Some(fw_present)); }
            *ctx_done.last_report.borrow_mut() = report.clone();
            render_health(&ctx_done, report.as_ref());
            if toast_on_done { ctx_done.coord.toast(tr(loc, "整机体检已完成。", "Health check completed.")); }
        },
    );
}

/// Confirm and execute one remediation, then refresh the audit so the strip reflects reality.
fn run_fix(ctx: &HealthCtx, fix: HomeFix, btn: &gtk4::Button) {
    let loc = ctx.loc;
    let (heading, body, accept, success) = fix_copy(fix, loc);
    let ctx_c = ctx.clone();
    let btn_w = btn.downgrade();
    confirm_action(Some(btn), heading, body, accept, move || {
        if let Some(btn_now) = btn_w.upgrade() {
            btn_now.set_sensitive(false);
        }
        let ctx_done = ctx_c.clone();
        let btn_done_w = btn_w.clone();
        ctx_c.coord.spawn_scoped(
            &ctx_c.runtime,
            async move {
                let res: Result<(), SystemOpsError> = match fix {
                    HomeFix::ThpMadvise => apply_thp_mode_via_polkit("madvise").await,
                    HomeFix::AudioXrunGuard => apply_audio_xrun_guard(true).await.map(|_| ()),
                    HomeFix::HostFirewall => {
                        tokio::task::spawn_blocking(|| toggle_host_firewall_via_polkit(true))
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))
                            .and_then(|r| r.map(|_| ()))
                    }
                };
                res
            },
            move |res| {
                if let Some(btn_done) = btn_done_w.upgrade() {
                    btn_done.set_sensitive(true);
                }
                match res {
                    Ok(()) => {
                        ctx_done.coord.toast(success);
                        rerun_health_audit(&ctx_done, false);
                    }
                    Err(SystemOpsError::PermissionDenied(_)) => ctx_done.coord.toast(tr(loc, "已取消系统授权，设置保持不变。", "Authorization cancelled; nothing was changed.")),
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("修复未能完成：{err}"),
                            UiLocale::EnUs => format!("The fix did not complete: {err}"),
                        };
                        ctx_done.coord.toast(&msg);
                    }
                }
            },
        );
    });
}
