//! Process scheduling priority (`nice`) action wiring for the per-process popover.
//!
//! - **Owns**: Priority preset button handlers backed by `set_process_nice`, negative-nice
//!   Polkit confirmation guarding, and fallback list refresh when the popover has closed before
//!   authorization completes.
//! - **Does NOT own**: CPU affinity presets, process pause/resume/kill signals, or button creation.
//! - **Safety**: Negative nice values always pass through `confirm_destructive`; `read_only_mode`
//!   and shared `op_busy` prevent unauthorized or overlapping Polkit prompts; `WeakRef` guards
//!   protect popover widgets on completion.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{SystemOpsError, set_process_nice};

use super::super::ProcRefreshWeakSlot;
use super::feedback::{
    ActionEnv, format_renice_cancelled_msg, format_renice_confirm_heading, format_renice_err_msg,
    format_renice_ok_msg,
};
use crate::domains::confirm_destructive;

enum ReniceErr {
    Cancelled,
    Failed(String),
}

/// Raising scheduling priority (negative `nice`) requires administrator Polkit authorization.
pub(super) const fn requires_renice_confirmation(target_nice: i32) -> bool {
    target_nice < 0
}

pub(super) fn wire_priority_actions(
    env: &ActionEnv,
    menu_btn: &gtk4::MenuButton,
    prio_btns: &Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
    refresh_slot: &ProcRefreshWeakSlot,
    disp_name: &str,
) {
    let target_pid = env.target_pid;
    let loc = env.loc;

    for (preset_nice, btn) in prio_btns.borrow().iter() {
        let target_nice = *preset_nice;
        let mb_w = menu_btn.downgrade();
        let ro = env.rt.read_only_mode;
        let busy_chk = Rc::clone(&env.op_busy);
        let env_c = env.clone();
        let ref_slot_c = refresh_slot.clone();
        let name_c = disp_name.to_string();

        let run_renice = Rc::new(move || {
            if env_c.rt.read_only_mode || env_c.op_busy.replace(true) {
                return;
            }
            (env_c.set_controls_sensitive)(false);
            if env_c.root_w.upgrade().is_some()
                && let Some(pop_lbl) = env_c.pop_msg_lbl.upgrade()
            {
                pop_lbl.set_text(tr(loc, "正在设置进程优先级…", "Applying process priority..."));
                pop_lbl.set_visible(true);
            }

            let env_fin = env_c.clone();
            let slot_fin = ref_slot_c.clone();
            env_c.coord.spawn_scoped(
                &env_c.rt,
                async move {
                    set_process_nice(target_pid, target_nice)
                        .await
                        .map_err(|e| match e {
                            SystemOpsError::PermissionDenied(_) => ReniceErr::Cancelled,
                            other => ReniceErr::Failed(other.to_string()),
                        })
                },
                move |res| {
                    env_fin.op_busy.set(false);
                    (env_fin.set_controls_sensitive)(true);
                    match res {
                        Ok(()) => {
                            env_fin.dirty_flag.set(true);
                            let msg = format_renice_ok_msg(loc, target_pid, target_nice);
                            if !env_fin.publish_feedback(&msg, true)
                                && let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        }
                        Err(ReniceErr::Cancelled) => {
                            let msg = format_renice_cancelled_msg(loc);
                            env_fin.publish_feedback(&msg, false);
                        }
                        Err(ReniceErr::Failed(err)) => {
                            let msg = format_renice_err_msg(loc, &err);
                            env_fin.publish_feedback(&msg, false);
                        }
                    }
                },
            );
        });

        btn.connect_clicked(move |_| {
            if ro || busy_chk.get() {
                return;
            }
            if requires_renice_confirmation(target_nice) {
                let heading = format_renice_confirm_heading(loc, &name_c, target_pid, target_nice);
                let body = tr(
                    loc,
                    "调高至负优先级数值需要通过 Polkit 管理员授权。",
                    "Setting a negative nice priority requires Polkit administrator authorization.",
                );
                let accept = tr(loc, "授权并应用", "Authorize & Apply");
                let exec_fn = Rc::clone(&run_renice);
                let parent = mb_w.upgrade();
                confirm_destructive(parent.as_ref(), &heading, body, accept, move || {
                    exec_fn();
                });
            } else {
                run_renice();
            }
        });
    }
}
