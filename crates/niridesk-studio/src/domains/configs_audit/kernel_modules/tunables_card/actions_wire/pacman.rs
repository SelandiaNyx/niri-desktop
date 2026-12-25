//! Pacman `ParallelDownloads` pill/spin cross-wiring and `/etc/pacman.conf` Polkit save handler
//! for `"kernel-tunables"`.
//!
//! Captures only `glib::WeakRef` handles across pill/spin signal closures so zero strong cycles
//! form between the preset buttons, spin box, and color switch.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::apply_pacman_options_via_polkit;

use super::TunablesWireCtx;
use super::messages::{PolkitMutationKind, format_pacman_confirm_body};
use super::super::clamp_parallel_downloads;
use super::super::widgets::TunablesWidgets;
use crate::domains::{confirm_destructive, set_pill_active};

/// Weakly cross-wire `ParallelDownloads` pill presets (`5` / `8` / `10`) <-> spin button.
pub(super) fn wire_pd_pill_sync(w: &TunablesWidgets) {
    for (target_pd, btn) in [
        (5_u32, &w.btn_pd_5),
        (8_u32, &w.btn_pd_8),
        (10_u32, &w.btn_pd_10),
    ] {
        let sp_w = w.pd_spin.downgrade();
        btn.connect_clicked(move |_| {
            if let Some(sp) = sp_w.upgrade() {
                sp.set_value(f64::from(target_pd));
            }
        });
    }

    let b5_w = w.btn_pd_5.downgrade();
    let b8_w = w.btn_pd_8.downgrade();
    let b10_w = w.btn_pd_10.downgrade();
    w.pd_spin.connect_value_changed(move |sp| {
        let val = clamp_parallel_downloads(sp.value());
        if let Some(b5) = b5_w.upgrade() {
            set_pill_active(&b5, val == 5);
        }
        if let Some(b8) = b8_w.upgrade() {
            set_pill_active(&b8, val == 8);
        }
        if let Some(b10) = b10_w.upgrade() {
            set_pill_active(&b10, val == 10);
        }
    });
}

/// Wire the Pacman apply button with shared `op_busy` guard and weak spin/switch reads.
pub(super) fn wire_pacman_apply(w: &TunablesWidgets, ctx: &TunablesWireCtx) {
    let ctx_p = ctx.clone();
    let sp_w = w.pd_spin.downgrade();
    let sw_w = w.pac_color_switch.downgrade();
    let loc = ctx.loc;
    w.btn_apply_pac.connect_clicked(move |b| {
        if ctx_p.runtime.read_only_mode || ctx_p.op_busy.get() {
            return;
        }
        let (Some(sp_ref), Some(sw_ref)) = (sp_w.upgrade(), sw_w.upgrade()) else {
            return;
        };
        let pd = clamp_parallel_downloads(sp_ref.value());
        let color = sw_ref.is_active();
        let body = format_pacman_confirm_body(pd, color, loc);
        let ctx_c = ctx_p.clone();
        confirm_destructive(
            Some(b),
            tr(loc, "应用 Pacman 配置", "Apply Pacman Options"),
            &body,
            tr(loc, "鉴权并保存", "Authorize & Save"),
            move || {
                ctx_c.run_polkit_mutation(PolkitMutationKind::Pacman, false, async move {
                    apply_pacman_options_via_polkit(pd, color).await
                });
            },
        );
    });
}
