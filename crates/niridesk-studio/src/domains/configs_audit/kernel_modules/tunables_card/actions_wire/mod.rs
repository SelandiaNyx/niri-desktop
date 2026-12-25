//! Signal wiring and Polkit mutation handlers for `"kernel-tunables"`.
//!
//! - `messages`: pure `zh_CN`/`en_US` formatters and VM preset specs (zero GTK dependency).
//! - `init_probe`: hook registration, `connect_destroy` cleanup, and initial background probe.
//! - `thp_vm`: THP mode and VM preset Polkit confirmation buttons.
//! - `pacman`: `ParallelDownloads` pill/spin weak sync and `/etc/pacman.conf` Polkit save.
//!
//! All async callbacks, dialogs, and sibling hooks capture `WeakTunablesWidgets` / `glib::WeakRef`
//! only so closing or destroying the card releases every GTK widget without reference cycles.

mod init_probe;
mod messages;
mod pacman;
mod thp_vm;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelTunablesSnapshot, SystemOpsError, probe_kernel_tunables};

use self::messages::{PolkitMutationKind, format_polkit_outcome, format_polkit_progress};
use super::widgets::{TunablesWidgets, WeakTunablesWidgets};
use crate::domains::DomainCoordinator;
use crate::domains::configs_audit::kernel_modules::helpers::thp_badge_copy;
use crate::domains::configs_audit::{ConfigsAuditHooks, classify_polkit_error};
use crate::runtime::StudioRuntime;

/// Weak-handle execution context shared across all signal wirers of `"kernel-tunables"`.
///
/// Cloning this context never retains strong references to any child widget owned by the card.
#[derive(Clone)]
pub(super) struct TunablesWireCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) hooks: ConfigsAuditHooks,
    pub(super) weak: WeakTunablesWidgets,
    pub(super) op_busy: Rc<Cell<bool>>,
    pub(super) sync_controls_sensitivity: Rc<dyn Fn()>,
    pub(super) sync_tunables_ui: Rc<dyn Fn(&KernelTunablesSnapshot)>,
    pub(super) loc: UiLocale,
}

impl TunablesWireCtx {
    /// Execute a confirmed Polkit mutation under the shared `op_busy` guard, then re-probe live
    /// kernel/Pacman state off the GTK main thread and publish localized status + toast feedback.
    pub(super) fn run_polkit_mutation<Fut>(
        &self,
        kind: PolkitMutationKind,
        update_thp_badge: bool,
        op: Fut,
    ) where
        Fut: Future<Output = Result<(), SystemOpsError>> + Send + 'static,
    {
        if self.op_busy.get() {
            return;
        }
        self.op_busy.set(true);
        (self.sync_controls_sensitivity)();
        self.weak
            .set_status(format_polkit_progress(kind, self.loc), false);

        let done = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                let res = op.await.map_err(classify_polkit_error);
                let snap_opt = tokio::task::spawn_blocking(probe_kernel_tunables)
                    .await
                    .ok();
                (res, snap_opt)
            },
            move |(res, snap_opt)| {
                done.op_busy.set(false);
                (done.sync_controls_sensitivity)();
                if let Some(ref snap) = snap_opt {
                    (done.sync_tunables_ui)(snap);
                    if update_thp_badge {
                        let (bt, bk) = thp_badge_copy(&snap.thp_enabled, done.loc);
                        done.weak.set_header_badge(bk, bt);
                    }
                }
                if res.is_ok() {
                    done.hooks.trigger_refresh_editor_catalog();
                    done.hooks.trigger_refresh_backup_archive();
                }
                let (msg, is_err) = format_polkit_outcome(kind, &res, done.loc);
                done.weak.set_status(&msg, is_err);
                done.coord.toast(&msg);
            },
        );
    }
}

pub(super) fn wire_tunables_actions(
    tune_card: &gtk4::Box,
    w: TunablesWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) {
    let weak = w.downgrade();
    let op_busy = Rc::new(Cell::new(false));
    let probed_once = Rc::new(Cell::new(false));

    let sync_controls_sensitivity: Rc<dyn Fn()> = {
        let ro = runtime.read_only_mode;
        let busy_r = Rc::clone(&op_busy);
        let probed_r = Rc::clone(&probed_once);
        let weak_s = weak.clone();
        Rc::new(move || {
            let enabled = !ro && probed_r.get() && !busy_r.get();
            weak_s.apply_sensitivity(enabled);
        })
    };

    let sync_tunables_ui: Rc<dyn Fn(&KernelTunablesSnapshot)> = {
        let weak_u = weak.clone();
        Rc::new(move |snap: &KernelTunablesSnapshot| {
            weak_u.apply_snapshot(snap, loc);
        })
    };

    let ctx = TunablesWireCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        weak,
        op_busy,
        sync_controls_sensitivity,
        sync_tunables_ui,
        loc,
    };

    init_probe::wire_hooks_and_initial_probe(tune_card, &ctx, probed_once);
    pacman::wire_pd_pill_sync(&w);
    thp_vm::wire_thp_buttons(&w, &ctx);
    thp_vm::wire_vm_presets(&w, &ctx);
    pacman::wire_pacman_apply(&w, &ctx);
}
