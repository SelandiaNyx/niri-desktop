//! Snapshot applier & async Fcitx5 probe coordinator for Card `"input-fcitx5"`.
//!
//! Decomposed into cohesive submodules:
//! - `weak_widgets`: `WeakFcitx5Widgets` / `LiveFcitx5Widgets`, `WeakRefreshHook`,
//!   `GuardReset` RAII guard, and Tier-2 sensitivity toggle.
//! - `sanitize`: Bidi/control-safe display text sanitizer and hero/env/error formatters.
//! - `im_rows`: Active input method list row rebuilder keeping raw IDs for backend writes.
//! - `apply`: Full snapshot applier binding probed state to live GTK widgets.
//! - `tests`: Unit tests for display sanitization and pure formatters.
//!
//! ## Lifecycle & Cycle-Breaking Invariants
//! - `apply_snapshot` and `trigger_probe` hold zero strong GTK widget refs (only
//!   `glib::WeakRef` / `WeakSegmentedControl`) and only a `WeakRefreshHook`, so no strong
//!   `refresh_hook -> trigger_probe -> apply_snapshot -> refresh_hook` cycle can form.
//! - `card.connect_destroy` clears `refresh_hook` and bumps `refresh_gen` so in-flight
//!   probes are discarded immediately upon card teardown.
//! - `trigger_probe` uses a monotonic `refresh_gen` counter so stale overlapping probes
//!   never overwrite newer snapshots or prematurely re-enable the refresh button.

mod apply;
mod im_rows;
mod sanitize;
mod weak_widgets;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{fcitx5_manager::Fcitx5Snapshot, scan_available_fcitx5_themes};

use super::handles::Fcitx5Ui;
use super::helpers::ProbedFcitx5Bundle;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

use super::review::Readout;
use apply::{ApplyContext, apply_fcitx5_snapshot};
use weak_widgets::WeakFcitx5Widgets;
pub(super) use weak_widgets::WeakRefreshHook;

/// Wire snapshot application and asynchronous Fcitx5 state probing onto `ui`.
///
/// Returns the shared `trigger_probe` closure and installs it into `ui.refresh_hook`
/// (cleared automatically on `ui.card` destroy).
pub(super) fn wire_snapshot_and_probe(
    ui: &Fcitx5Ui,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let weak_ui = WeakFcitx5Widgets::from_ui(ui);
    let refresh_gen = Rc::new(Cell::new(0_u64));

    let apply_ctx = Rc::new(ApplyContext {
        changes: ui.changes.clone(),
        weak_ui,
        updating_ui: Rc::clone(&ui.updating_ui),
        current_state: Rc::clone(&ui.current_state),
        core_state: Rc::clone(&ui.core_state),
        ui_state: Rc::clone(&ui.ui_state),
        pinyin_state: Rc::clone(&ui.pinyin_state),
        theme_options: Rc::clone(&ui.theme_options),
        add_im_candidates: Rc::clone(&ui.add_im_candidates),
        ro: ui.ro,
        loc,
    });

    let trigger_probe: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let ctx_ref = Rc::clone(&apply_ctx);
        let r_btn_w = ui.refresh_btn.downgrade();
        let gen_ctr = Rc::clone(&refresh_gen);
        let busy = Rc::clone(&ui.busy);
        let card = ui.card.downgrade();

        Rc::new(move || {
            if busy.get() {
                return;
            }
            ctx_ref.changes.invalidate();
            if let Some(live) = card.upgrade() {
                live.set_sensitive(false);
            }
            let card_done = card.clone();
            let ticket = gen_ctr.get().wrapping_add(1);
            gen_ctr.set(ticket);
            if let Some(r_btn) = r_btn_w.upgrade() {
                r_btn.set_sensitive(false);
            }

            let r_done_w = r_btn_w.clone();
            let ctx_done = Rc::clone(&ctx_ref);
            let gen_done = Rc::clone(&gen_ctr);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        let (state, snapshot) = Fcitx5Snapshot::probe();
                        ProbedFcitx5Bundle {
                            access: Readout::inspect(snapshot),
                            state,
                            themes: scan_available_fcitx5_themes(),
                        }
                    })
                    .await
                    .ok()
                },
                move |maybe_bundle| {
                    if gen_done.get() != ticket {
                        return;
                    }
                    if let Some(live) = card_done.upgrade() {
                        live.set_sensitive(true);
                    }
                    if let Some(r_done) = r_done_w.upgrade() {
                        r_done.set_sensitive(true);
                    }
                    if let Some(bundle) = maybe_bundle {
                        apply_fcitx5_snapshot(&ctx_done, bundle);
                    } else {
                        ctx_done.changes.update(Readout::inspect(Err(
                            niridesk_sys::fcitx5_manager::Fcitx5Problem::Unreadable,
                        )));
                    }
                },
            );
        })
    };

    *ui.refresh_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));
    {
        let slot_clear = Rc::clone(&ui.refresh_hook);
        let gen_destroy = Rc::clone(&refresh_gen);
        let changes = ui.changes.clone();
        ui.card.connect_destroy(move |_| {
            changes.invalidate();
            gen_destroy.set(gen_destroy.get().wrapping_add(1));
            if let Ok(mut slot) = slot_clear.try_borrow_mut() {
                slot.take();
            }
        });
    }

    trigger_probe
}
