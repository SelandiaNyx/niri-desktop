//! Mutating signal, priority, and CPU-affinity action wiring for the per-process popover.
//!
//! - **Owns**: `PopoverActionsCtx`, `wire_popover_actions`, shared in-flight mutual-exclusion
//!   gating (`op_busy` + control sensitivity toggling), and dispatch to `affinity`, `priority`,
//!   `signals`, and `feedback`.
//! - **Does NOT own**: Popover layout/inspection widgets (`popover_controls`, `popover_inspect`),
//!   row rendering (`process_rows`), or card-level refresh sanitization (`card_shell`).
//! - **Safety**: Enforces `read_only_mode`, single-flight `op_busy` gating, destructive-action
//!   confirmations (priority raises, SIGSTOP, SIGKILL), `WeakRef` guards for popover/flow roots,
//!   and Bidi/control-character sanitization for all displayed names and backend errors.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::CpuTopologyInfo;

use super::ProcRefreshWeakSlot;
use super::popover_inspect::AffinityPresetButtons;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

mod affinity;
mod feedback;
mod priority;
mod signals;

#[cfg(test)]
mod tests;

use feedback::{ActionEnv, sanitize_action_name};

pub(super) struct PopoverActionsCtx<'a> {
    pub(super) rt: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) status_lbl: &'a gtk4::Label,
    pub(super) popover: &'a gtk4::Popover,
    pub(super) pop_scroller: &'a gtk4::ScrolledWindow,
    pub(super) root: &'a gtk4::Box,
    pub(super) preview: &'a super::arguments::Preview,
    pub(super) is_user_controllable: bool,
    pub(super) prio_btns: &'a Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
    pub(super) pop_refresh_btn: &'a gtk4::Button,
    pub(super) aff_flow: &'a gtk4::FlowBox,
    pub(super) aff_btns: &'a AffinityPresetButtons,
    pub(super) topo: &'a CpuTopologyInfo,
    pub(super) pause_btn: &'a gtk4::Button,
    pub(super) resume_btn: &'a gtk4::Button,
    pub(super) force_kill_btn: &'a gtk4::Button,
    pub(super) pop_msg_lbl: &'a gtk4::Label,
    pub(super) reload_detail: &'a Rc<dyn Fn()>,
    pub(super) refresh_slot: &'a ProcRefreshWeakSlot,
    pub(super) dirty_flag: &'a Rc<Cell<bool>>,
    pub(super) target: Option<niridesk_sys::ProcessTarget>,
    pub(super) disp_name: &'a str,
    pub(super) loc: UiLocale,
}

pub(super) fn wire_popover_actions(ctx: PopoverActionsCtx<'_>) {
    ctx.popover.set_child(Some(ctx.pop_scroller));
    let Some(target) = ctx.target.filter(|_| {
        ctx.is_user_controllable && !ctx.rt.read_only_mode && !ctx.rt.gallery
    }) else {
        return;
    };
    // Gate all mutating popover controls while any async op is in flight to prevent duplicate
    // Polkit dialogs or racing signal requests.
    let op_busy = Rc::new(Cell::new(false));
    let set_controls_sensitive: Rc<dyn Fn(bool)> = {
        let prio_s = Rc::downgrade(ctx.prio_btns);
        let aff_s = Rc::downgrade(ctx.aff_btns);
        let pause_s = ctx.pause_btn.downgrade();
        let resume_s = ctx.resume_btn.downgrade();
        let kill_s = ctx.force_kill_btn.downgrade();
        let preview = ctx.preview.clone();
        Rc::new(move |sens: bool| {
            preview.set_enabled(sens);
            if let Some(prio_rc) = prio_s.upgrade() {
                for (_, b) in prio_rc.borrow().iter() {
                    b.set_sensitive(sens);
                }
            }
            if let Some(aff_rc) = aff_s.upgrade() {
                for (_, _, b) in aff_rc.borrow().iter() {
                    b.set_sensitive(sens);
                }
            }
            if let Some(b) = pause_s.upgrade() {
                b.set_sensitive(sens);
            }
            if let Some(b) = resume_s.upgrade() {
                b.set_sensitive(sens);
            }
            if let Some(b) = kill_s.upgrade() {
                b.set_sensitive(sens);
            }
        })
    };

    let env = ActionEnv {
        rt: ctx.rt.clone(),
        coord: ctx.coord.clone(),
        generation: ctx.coord.generation(),
        status_lbl: ctx.status_lbl.downgrade(),
        pop_msg_lbl: ctx.pop_msg_lbl.downgrade(),
        root_w: ctx.root.downgrade(),
        dirty_flag: Rc::clone(ctx.dirty_flag),
        // The refresh button owns the loader, which in turn updates pause
        // and priority buttons. Their actions must not retain the loader.
        reload_detail: Rc::downgrade(ctx.reload_detail),
        op_busy,
        set_controls_sensitive,
        target,
        loc: ctx.loc,
    };
    let safe_name = sanitize_action_name(ctx.disp_name, target.pid());

    affinity::wire_affinity_actions(
        &env,
        ctx.is_user_controllable,
        ctx.aff_flow,
        ctx.aff_btns,
        ctx.topo,
    );
    priority::wire_priority_actions(&env, &ctx, &safe_name);
    signals::wire_state_actions(&env, ctx.pause_btn, ctx.resume_btn, &safe_name);
    signals::wire_force_kill_action(
        &env,
        ctx.popover,
        ctx.force_kill_btn,
        ctx.refresh_slot,
        &safe_name,
    );

    // Clear strong button registries on popover destroy so Task Manager refreshes never leak.
    {
        let prio_clear = Rc::clone(ctx.prio_btns);
        let aff_clear = Rc::clone(ctx.aff_btns);
        ctx.popover.connect_destroy(move |_| {
            if let Ok(mut g) = prio_clear.try_borrow_mut() {
                g.clear();
            }
            if let Ok(mut g) = aff_clear.try_borrow_mut() {
                g.clear();
            }
        });
    }
}
