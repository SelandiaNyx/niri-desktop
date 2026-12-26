//! 7-layer health & one-click auto-fix banner (`"home-autofix"`) for Home Card 1.
//!
//! - **Owns**: [`HealthBannerWidgets`], [`build_health_banner`], and [`wire_health_banner`].
//! - **Does NOT own**: Audit rendering / Polkit execution (`super::super::health_render`),
//!   `.pacnew` scanning (`pacnew_strip.rs`), or wireless battery readiness (`wireless_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Preserves exact deep-jump targets
//!   (`(StudioTab::ConfigsAudit, "system-audit")` default), respects `runtime.read_only_mode`,
//!   and never touches backend state during widget construction.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use super::super::health_render::{
    HealthCtx, HealthTileSyncFn, render_health, rerun_health_audit,
};
use crate::domains::{DomainCoordinator, make_pill_button, safe_icon, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Widgets created for the 7-layer health banner before `refresh_pacnew` is wired in.
pub(super) struct HealthBannerWidgets {
    banner: gtk4::Box,
    summary_trigger: gtk4::Button,
    summary_icon: gtk4::Image,
    summary_lbl: gtk4::Label,
    review_btn: gtk4::Button,
    issues_box: gtk4::Box,
    rerun_btn: gtk4::Button,
}

/// Build the 7-layer health & auto-fix banner, attach it to `ov_body`, and register the
/// `"home-autofix"` deep-jump card anchor.
pub(super) fn build_health_banner(
    coord: &DomainCoordinator,
    scroller: &gtk4::ScrolledWindow,
    ov_body: &gtk4::Box,
    loc: UiLocale,
) -> HealthBannerWidgets {
    let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    banner.add_css_class("nd-autofix-banner");
    let banner_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_icon = safe_icon(Some("emblem-ok-symbolic"), "emblem-default-symbolic");
    summary_icon.set_pixel_size(20);
    summary_icon.add_css_class("nd-autofix-icon");
    let summary_lbl = gtk4::Label::new(None);
    summary_lbl.add_css_class("nd-row-title");
    summary_lbl.set_halign(gtk4::Align::Fill);
    summary_lbl.set_hexpand(true);
    summary_lbl.set_wrap(true);
    summary_lbl.set_xalign(0.0);
    summary_inner.append(&summary_icon);
    summary_inner.append(&summary_lbl);
    let summary_trigger = gtk4::Button::builder().child(&summary_inner).build();
    summary_trigger.add_css_class("nd-autofix-trigger");
    summary_trigger.set_hexpand(true);
    set_pointer(&summary_trigger);

    let review_btn = make_pill_button(tr(loc, "立即查看", "Review Now"), true);
    review_btn.set_valign(gtk4::Align::Center);
    review_btn.set_visible(false);

    let rerun_btn = make_pill_button(tr(loc, "重新体检", "Re-check"), false);
    rerun_btn.set_valign(gtk4::Align::Center);
    rerun_btn.set_tooltip_text(Some(tr(
        loc,
        "重新运行七层整机体检",
        "Run the 7-layer health check again",
    )));
    banner_head.append(&summary_trigger);
    banner_head.append(&review_btn);
    banner_head.append(&rerun_btn);
    let issues_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    banner.append(&banner_head);
    banner.append(&issues_box);
    ov_body.append(&banner);
    coord.register_card("home-autofix", scroller, &banner);

    HealthBannerWidgets {
        banner,
        summary_trigger,
        summary_icon,
        summary_lbl,
        review_btn,
        issues_box,
        rerun_btn,
    }
}

/// Wire navigation triggers, initial audit rendering, and the async re-check button for the
/// 7-layer health banner once `refresh_pacnew` has been constructed.
// Single internal call site (`autofix_strips::mod`); passes 9 runtime/widget/callback handles to assemble `HealthCtx`.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_health_banner(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    widgets: HealthBannerWidgets,
    hero_badge: &gtk4::Label,
    hero_badge_btn: &gtk4::Button,
    sync_health_tile: HealthTileSyncFn,
    refresh_pacnew: Rc<dyn Fn()>,
    loc: UiLocale,
) {
    let top_target: Rc<Cell<(StudioTab, &'static str)>> =
        Rc::new(Cell::new((StudioTab::ConfigsAudit, "system-audit")));
    for trigger in [hero_badge_btn, &widgets.review_btn, &widgets.summary_trigger] {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        trigger.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }

    let rerun_btn = widgets.rerun_btn.clone();
    let banner_destroy = widgets.banner.clone();
    let health_ctx = HealthCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        banner: widgets.banner.downgrade(),
        summary_trigger: widgets.summary_trigger.downgrade(),
        summary_icon: widgets.summary_icon.downgrade(),
        summary_lbl: widgets.summary_lbl.downgrade(),
        review_btn: widgets.review_btn.downgrade(),
        issues_box: widgets.issues_box.downgrade(),
        rerun_btn: widgets.rerun_btn.downgrade(),
        hero_badge: hero_badge.downgrade(),
        hero_badge_btn: hero_badge_btn.downgrade(),
        top_target,
        sync_health_tile,
        refresh_pacnew,
        firewall_backend_present: Rc::new(Cell::new(None)),
        last_report: Rc::new(RefCell::new(initial.health_audit.clone())),
        busy: Rc::new(Cell::new(false)),
    };
    render_health(&health_ctx, initial.health_audit.as_ref());
    if runtime.read_only_mode {
        rerun_btn.set_sensitive(false);
        rerun_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        // Store `HealthCtx` with weak widget handles inside a destroy-cleared slot so
        // `rerun_btn`'s closure never forms a strong GTK reference cycle.
        let ctx_slot = Rc::new(RefCell::new(Some(health_ctx)));
        let ctx_click = Rc::clone(&ctx_slot);
        rerun_btn.connect_clicked(move |_| {
            let ctx_opt = ctx_click.borrow().clone();
            if let Some(ctx) = ctx_opt {
                rerun_health_audit(&ctx, true);
            }
        });
        banner_destroy.connect_destroy(move |_| {
            if let Ok(mut s) = ctx_slot.try_borrow_mut() {
                *s = None;
            }
        });
    }
}
