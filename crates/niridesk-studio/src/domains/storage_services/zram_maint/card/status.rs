//! Weak-referenced UI status applier and async probe refresh for `storage-zram-maint`.
//!
//! - **What this file owns**:
//!   - [`ZramCardWeakWidgets`] bundle holding `glib::WeakRef` handles for every widget updated
//!     by reactive probes or Polkit action callbacks.
//!   - `make_apply_status`: applies sanitized [`PowerHardwareStatus`] snapshots without
//!     triggering switch `state-set` Polkit confirmations or violating `read_only_mode`.
//!   - `make_refresh_status`: spawns off-main-thread probes via `coord.spawn_scoped` and skips
//!     updates/toasts safely if widgets were already destroyed.
//! - **Explicitly does NOT own**: Bidi sanitization or text formatting (`format`), widget
//!   construction (`readout`, `controls`), or Polkit mutations (`super::super::zram_actions`).
//! - **Safety & degradation boundaries**: Captured widgets are exclusively `glib::WeakRef`;
//!   zero `.unwrap()`/`.expect()` and zero main-thread blocking calls.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PowerHardwareStatus, probe_power_hardware_status};

use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state, set_pill_active};
use crate::runtime::StudioRuntime;

use super::super::helpers::{
    is_zram_generator_installed, normalize_zram_algo, normalize_zram_size_preset,
    probe_active_zram_devices,
};
use super::ZramStatusApplier;
use super::format::{
    MAX_ZRAM_FIELD_CHARS, format_maint_badge, format_probe_error_msg, format_zram_algo_text,
    format_zram_badge, format_zram_device_text, format_zram_expr_text, sanitize_display_text,
};

/// Weak-referenced widget bundle updated whenever ZRAM/maintenance status is refreshed.
pub(super) struct ZramCardWeakWidgets {
    zram_badge: glib::WeakRef<gtk4::Label>,
    dev_val_lbl: glib::WeakRef<gtk4::Label>,
    expr_val_lbl: glib::WeakRef<gtk4::Label>,
    algo_val_lbl: glib::WeakRef<gtk4::Label>,
    missing_banner: glib::WeakRef<gtk4::Box>,
    size_buttons: Vec<(&'static str, glib::WeakRef<gtk4::Button>)>,
    algo_buttons: Vec<(&'static str, glib::WeakRef<gtk4::Button>)>,
    oomd_badge: glib::WeakRef<gtk4::Label>,
    oomd_switch: glib::WeakRef<gtk4::Switch>,
    fstrim_badge: glib::WeakRef<gtk4::Label>,
    fstrim_switch: glib::WeakRef<gtk4::Switch>,
}

impl ZramCardWeakWidgets {
    // Single internal call site (`zram_maint::card`); downgrades 11 distinct widget handles directly into weak refs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_widgets(
        zram_badge: &gtk4::Label,
        dev_val_lbl: &gtk4::Label,
        expr_val_lbl: &gtk4::Label,
        algo_val_lbl: &gtk4::Label,
        missing_banner: &gtk4::Box,
        size_buttons: &[(&'static str, gtk4::Button)],
        algo_buttons: &[(&'static str, gtk4::Button)],
        oomd_badge: &gtk4::Label,
        oomd_switch: &gtk4::Switch,
        fstrim_badge: &gtk4::Label,
        fstrim_switch: &gtk4::Switch,
    ) -> Self {
        Self {
            zram_badge: zram_badge.downgrade(),
            dev_val_lbl: dev_val_lbl.downgrade(),
            expr_val_lbl: expr_val_lbl.downgrade(),
            algo_val_lbl: algo_val_lbl.downgrade(),
            missing_banner: missing_banner.downgrade(),
            size_buttons: size_buttons.iter().map(|(k, b)| (*k, b.downgrade())).collect(),
            algo_buttons: algo_buttons.iter().map(|(k, b)| (*k, b.downgrade())).collect(),
            oomd_badge: oomd_badge.downgrade(),
            oomd_switch: oomd_switch.downgrade(),
            fstrim_badge: fstrim_badge.downgrade(),
            fstrim_switch: fstrim_switch.downgrade(),
        }
    }
}

/// Create the reactive [`ZramStatusApplier`] closure holding only `glib::WeakRef` handles.
pub(super) fn make_apply_status(
    weak: ZramCardWeakWidgets,
    selected_size: Rc<RefCell<String>>,
    selected_algo: Rc<RefCell<String>>,
    updating_switches: Rc<Cell<bool>>,
    read_only_mode: bool,
    loc: UiLocale,
) -> ZramStatusApplier {
    Rc::new(move |st: &PowerHardwareStatus, gen_ok: bool, zram_devs: &[String]| {
        if let Some(miss_box) = weak.missing_banner.upgrade() {
            miss_box.set_visible(!gen_ok);
        }
        if let Some(z_badge) = weak.zram_badge.upgrade() {
            let (kind, lbl) = format_zram_badge(st, gen_ok, loc);
            set_badge_state(&z_badge, kind, lbl);
        }
        if let Some(d_lbl) = weak.dev_val_lbl.upgrade() {
            d_lbl.set_text(&format_zram_device_text(st, zram_devs, loc));
        }
        if let Some(e_lbl) = weak.expr_val_lbl.upgrade() {
            e_lbl.set_text(&format_zram_expr_text(st, loc));
        }
        if let Some(a_lbl) = weak.algo_val_lbl.upgrade() {
            a_lbl.set_text(&format_zram_algo_text(st, loc));
        }

        let clean_expr = sanitize_display_text(&st.zram_size_expr, MAX_ZRAM_FIELD_CHARS);
        if !clean_expr.is_empty() {
            let norm = normalize_zram_size_preset(&clean_expr);
            *selected_size.borrow_mut() = norm.to_string();
            for (k, weak_btn) in &weak.size_buttons {
                if let Some(b) = weak_btn.upgrade() {
                    set_pill_active(&b, *k == norm);
                }
            }
        }
        let clean_algo = sanitize_display_text(&st.zram_algo, MAX_ZRAM_FIELD_CHARS);
        if !clean_algo.is_empty() {
            let norm_a = normalize_zram_algo(&clean_algo);
            *selected_algo.borrow_mut() = norm_a.to_string();
            for (k, weak_btn) in &weak.algo_buttons {
                if let Some(b) = weak_btn.upgrade() {
                    set_pill_active(&b, *k == norm_a);
                }
            }
        }

        // Guard switch updates so programmatic `set_state` never triggers Polkit confirmations.
        updating_switches.set(true);
        if let Some(oom_b) = weak.oomd_badge.upgrade() {
            let (kind, lbl) = format_maint_badge(st.oomd_active, "运行中", "Active", loc);
            set_badge_state(&oom_b, kind, lbl);
        }
        if let Some(oom_sw) = weak.oomd_switch.upgrade() {
            oom_sw.set_active(st.oomd_active);
            oom_sw.set_state(st.oomd_active);
            oom_sw.set_sensitive(!read_only_mode);
        }
        if let Some(trim_b) = weak.fstrim_badge.upgrade() {
            let (kind, lbl) = format_maint_badge(st.fstrim_timer_active, "已启用", "Active", loc);
            set_badge_state(&trim_b, kind, lbl);
        }
        if let Some(trim_sw) = weak.fstrim_switch.upgrade() {
            trim_sw.set_active(st.fstrim_timer_active);
            trim_sw.set_state(st.fstrim_timer_active);
            trim_sw.set_sensitive(!read_only_mode);
        }
        updating_switches.set(false);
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

    Rc::new(move || {
        let Some(btn_now) = btn_rf.upgrade() else {
            return;
        };
        btn_now.set_sensitive(false);
        let btn_done = btn_rf.clone();
        let st_done = st_rf.clone();
        let badge_done = z_badge_rf.clone();
        let applier_done = Rc::clone(&applier);
        let coord_done = coord_c.clone();

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(|| {
                    (
                        probe_power_hardware_status(),
                        is_zram_generator_installed(),
                        probe_active_zram_devices(),
                    )
                })
                .await
                .map_err(|e| e.to_string())
            },
            move |res| {
                let btn_alive = btn_done.upgrade().map(|btn| {
                    btn.set_sensitive(true);
                });
                match res {
                    Ok((st, gen_ok, devs)) => applier_done(&st, gen_ok, &devs),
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
