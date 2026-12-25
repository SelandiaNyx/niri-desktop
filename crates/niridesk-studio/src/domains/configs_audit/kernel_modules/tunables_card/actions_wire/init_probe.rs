//! Sibling sync-hook registration, destroy cleanup, and initial background probe for
//! `"kernel-tunables"`.
//!
//! Keeps `probe_kernel_tunables()` strictly off the GTK main thread and clears
//! `hooks.sync_tunables` on `connect_destroy` so destroyed cards cannot retain closures.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::probe_kernel_tunables;

use super::TunablesWireCtx;
use super::messages::{format_probe_error, probe_ok_status};
use crate::domains::BadgeKind;

pub(super) fn wire_hooks_and_initial_probe(
    tune_card: &gtk4::Box,
    ctx: &TunablesWireCtx,
    probed_once: Rc<Cell<bool>>,
) {
    *ctx.hooks.sync_tunables.borrow_mut() = Some(Rc::clone(&ctx.sync_tunables_ui));
    {
        let hook_slot = Rc::clone(&ctx.hooks.sync_tunables);
        tune_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }

    // Perform initial `probe_kernel_tunables()` off the GTK main thread.
    let sync_init = Rc::clone(&ctx.sync_tunables_ui);
    let sens_init = Rc::clone(&ctx.sync_controls_sensitivity);
    let weak_init = ctx.weak.clone();
    let loc = ctx.loc;
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            tokio::task::spawn_blocking(probe_kernel_tunables)
                .await
                .map_err(|e| e.to_string())
        },
        move |res| match res {
            Ok(snap) => {
                probed_once.set(true);
                sync_init(&snap);
                sens_init();
                weak_init.set_status(probe_ok_status(loc), false);
            }
            Err(err) => {
                weak_init.set_header_badge(BadgeKind::Err, tr(loc, "读取失败", "Probe Failed"));
                let msg = format_probe_error(&err, loc);
                if let Some(vm_lbl) = weak_init.vm_readout_lbl.upgrade() {
                    vm_lbl.set_text(&msg);
                }
                weak_init.set_status(&msg, true);
            }
        },
    );
}
