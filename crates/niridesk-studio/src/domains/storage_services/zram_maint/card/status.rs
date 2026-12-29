//! Apply live ZRAM readouts after a worker returns. Widget references
//! are weak. Maintenance jobs and editable boot settings use independent
//! state so a refresh cannot discard a pending review or receipt.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

use super::super::helpers::{RuntimeStatus, probe_runtime};
use super::ZramStatusApplier;
use super::format::{
    format_probe_error_msg, format_zram_algo_text, format_zram_badge, format_zram_device_text,
    format_zram_expr_text,
};

/// Weak-referenced widget bundle updated whenever ZRAM status is refreshed.
pub(super) struct ZramCardWeakWidgets {
    zram_badge: glib::WeakRef<gtk4::Label>,
    dev_val_lbl: glib::WeakRef<gtk4::Label>,
    expr_val_lbl: glib::WeakRef<gtk4::Label>,
    algo_val_lbl: glib::WeakRef<gtk4::Label>,
    missing_banner: glib::WeakRef<gtk4::Box>,
}

impl ZramCardWeakWidgets {
    pub(super) fn from_widgets(
        zram_badge: &gtk4::Label,
        dev_val_lbl: &gtk4::Label,
        expr_val_lbl: &gtk4::Label,
        algo_val_lbl: &gtk4::Label,
        missing_banner: &gtk4::Box,
    ) -> Self {
        Self {
            zram_badge: zram_badge.downgrade(),
            dev_val_lbl: dev_val_lbl.downgrade(),
            expr_val_lbl: expr_val_lbl.downgrade(),
            algo_val_lbl: algo_val_lbl.downgrade(),
            missing_banner: missing_banner.downgrade(),
        }
    }
}

/// Create the reactive [`ZramStatusApplier`] closure holding only `glib::WeakRef` handles.
pub(super) fn make_apply_status(weak: ZramCardWeakWidgets, loc: UiLocale) -> ZramStatusApplier {
    Rc::new(move |runtime: &RuntimeStatus| {
        let st = runtime;
        let gen_ok = runtime.generator;
        let zram_devs = runtime.devices.as_deref().unwrap_or_default();
        if let Some(miss_box) = weak.missing_banner.upgrade() {
            miss_box.set_visible(!gen_ok);
        }
        if let Some(z_badge) = weak.zram_badge.upgrade() {
            let (kind, lbl) = if runtime.devices.is_none() {
                (
                    BadgeKind::Warn,
                    tr(loc, "交换区状态未知", "Swap status unavailable"),
                )
            } else {
                format_zram_badge(st, gen_ok, loc)
            };
            set_badge_state(&z_badge, kind, lbl);
        }
        if let Some(d_lbl) = weak.dev_val_lbl.upgrade() {
            if runtime.devices.is_some() {
                d_lbl.set_text(&format_zram_device_text(st, zram_devs, loc));
            } else {
                d_lbl.set_text("—");
            }
        }
        if let Some(e_lbl) = weak.expr_val_lbl.upgrade() {
            e_lbl.set_text(&format_zram_expr_text(st, loc));
        }
        if let Some(a_lbl) = weak.algo_val_lbl.upgrade() {
            a_lbl.set_text(&format_zram_algo_text(st, loc));
        }
    })
}

/// Build the background probe refresh closure capturing only `glib::WeakRef` widget handles.
pub(super) fn make_refresh_status(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    apply_status: &ZramStatusApplier,
    refresh_btn: &gtk4::Button,
    status_lbl: &gtk4::Label,
    zram_badge: &gtk4::Label,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let applier = Rc::clone(apply_status);
    let btn_rf = refresh_btn.downgrade();
    let st_rf = status_lbl.downgrade();
    let z_badge_rf = zram_badge.downgrade();
    let stamp = Rc::new(Cell::new(0_u64));

    Rc::new(move || {
        let Some(btn_now) = btn_rf.upgrade() else {
            return;
        };
        let epoch = stamp.get().wrapping_add(1);
        stamp.set(epoch);
        let latest = Rc::clone(&stamp);
        btn_now.set_sensitive(false);
        let btn_done = btn_rf.clone();
        let st_done = st_rf.clone();
        let badge_done = z_badge_rf.clone();
        let applier_done = Rc::clone(&applier);
        let coord_done = coord_c.clone();

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(probe_runtime)
                    .await
                    .map_err(|_| String::new())
            },
            move |res| {
                if latest.get() != epoch {
                    return;
                }
                let btn_alive = btn_done.upgrade().map(|btn| {
                    btn.set_sensitive(true);
                });
                match res {
                    Ok(snapshot) => {
                        if let Some(status) = st_done.upgrade() {
                            status.set_visible(false)
                        }
                        applier_done(&snapshot)
                    }
                    Err(err) => {
                        let badge_alive = badge_done.upgrade().map(|badge| {
                            set_badge_state(
                                &badge,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                        });
                        let msg = format_probe_error_msg(&err, loc);
                        let st_alive = st_done.upgrade().map(|st_lbl| {
                            st_lbl.set_visible(true);
                            st_lbl.add_css_class("error");
                            st_lbl.set_text(&msg);
                        });
                        if btn_alive.is_some() || badge_alive.is_some() || st_alive.is_some() {
                            coord_done.toast(&msg);
                        }
                    }
                }
            },
        );
    })
}
