//! THP (`madvise`/`always`/`never`) and VM preset (`balanced`/`gaming`) Polkit button wiring for
//! `"kernel-tunables"`.
//!
//! All mutating handlers verify `!read_only_mode && !op_busy`, prompt via `confirm_destructive`,
//! and route execution through `TunablesWireCtx::run_polkit_mutation`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{apply_thp_mode_via_polkit, apply_vm_tunables_via_polkit};

use super::TunablesWireCtx;
use super::messages::{
    PolkitMutationKind, VM_PRESET_BALANCED, VM_PRESET_GAMING, format_vm_preset_confirm_body,
};
use super::super::widgets::TunablesWidgets;
use crate::domains::configs_audit::kernel_modules::helpers::format_thp_confirm_body;
use crate::domains::confirm_destructive;

/// Wire THP mode buttons with shared `op_busy` guard and live header badge refresh.
pub(super) fn wire_thp_buttons(w: &TunablesWidgets, ctx: &TunablesWireCtx) {
    let loc = ctx.loc;
    for (mode, btn) in [
        ("madvise", &w.btn_thp_madvise),
        ("always", &w.btn_thp_always),
        ("never", &w.btn_thp_never),
    ] {
        let ctx_t = ctx.clone();
        btn.connect_clicked(move |b| {
            if ctx_t.runtime.read_only_mode || ctx_t.op_busy.get() {
                return;
            }
            let mode_owned = mode.to_string();
            let body = format_thp_confirm_body(&mode_owned, loc);
            let ctx_c = ctx_t.clone();
            confirm_destructive(
                Some(b),
                tr(loc, "应用透明大页策略", "Apply THP Policy"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    ctx_c.run_polkit_mutation(PolkitMutationKind::Thp, true, async move {
                        apply_thp_mode_via_polkit(&mode_owned).await
                    });
                },
            );
        });
    }
}

/// Wire VM/gaming `sysctl` preset buttons with shared `op_busy` guard.
pub(super) fn wire_vm_presets(w: &TunablesWidgets, ctx: &TunablesWireCtx) {
    let loc = ctx.loc;
    for (btn, preset) in [
        (&w.btn_vm_balanced, VM_PRESET_BALANCED),
        (&w.btn_vm_gaming, VM_PRESET_GAMING),
    ] {
        let ctx_v = ctx.clone();
        btn.connect_clicked(move |b| {
            if ctx_v.runtime.read_only_mode || ctx_v.op_busy.get() {
                return;
            }
            let body = format_vm_preset_confirm_body(preset, loc);
            let ctx_c = ctx_v.clone();
            confirm_destructive(
                Some(b),
                tr(loc, "应用虚拟内存预设", "Apply VM Preset"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    ctx_c.run_polkit_mutation(PolkitMutationKind::VmPreset, false, async move {
                        apply_vm_tunables_via_polkit(
                            preset.swappiness,
                            preset.max_map_count,
                            preset.vfs_cache_pressure,
                        )
                        .await
                    });
                },
            );
        });
    }
}
