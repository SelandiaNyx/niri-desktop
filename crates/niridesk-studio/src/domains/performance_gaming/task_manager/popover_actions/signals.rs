//! Single-process controls. Pause and force-quit require a fresh decision.
//! Hold the same action across the question, the checked pidfd call and
//! the resulting refresh. Never retry a rejected or stale signal.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::UserSignal;

use super::super::{ProcRefreshWeakSlot, action::Action};
use super::feedback::{
    ActionEnv, format_kill_confirm_heading, format_kill_err_msg, format_kill_ok_msg,
    format_pause_confirm_heading, format_state_err_msg, format_state_ok_msg,
};
use crate::domains::process_actions::process_job;

pub(super) const fn requires_state_confirmation(suspend: bool) -> bool {
    suspend
}

fn set_state(env: &ActionEnv, action: Action, suspend: bool) {
    let (target, loc) = (env.target, env.loc);
    let signal = if suspend {
        UserSignal::Suspend
    } else {
        UserSignal::Resume
    };
    let complete = env.clone();
    env.coord.spawn_scoped(
        &env.rt,
        process_job(loc, move || target.signal(signal)),
        move |result| {
            drop(action);
            // An exited or replaced process also invalidates the current view.
            complete.dirty_flag.set(true);
            let message = match result {
                Ok(()) => format_state_ok_msg(loc, target.pid(), suspend),
                Err(error) => format_state_err_msg(loc, &error),
            };
            complete.publish_feedback(&message, true);
        },
    );
}

pub(super) fn wire_state_actions(
    env: &ActionEnv,
    pause_btn: &gtk4::Button,
    resume_btn: &gtk4::Button,
    disp_name: &str,
) {
    for (button, suspend) in [(pause_btn, true), (resume_btn, false)] {
        let env = env.clone();
        let name = disp_name.to_owned();
        button.connect_clicked(move |_| {
            let Some(action) = env.begin() else { return };
            if !requires_state_confirmation(suspend) {
                return set_state(&env, action, suspend);
            }
            let loc = env.loc;
            let request = env.clone();
            let Some(root) = env.root_w.upgrade() else {return};
            action.confirm_inline(
                &root,
                &format_pause_confirm_heading(loc, &name, env.target.pid()),
                tr(loc,
                    "暂停进程可能使窗口、声音或桌面暂时无响应。稍后可在这里恢复。",
                    "Pausing this process may freeze a window, sound or the desktop. You can resume it here."),
                tr(loc, "暂停进程", "Pause Process"),
                move |action| set_state(&request, action, true),
            );
        });
    }
}

pub(super) fn wire_force_kill_action(
    env: &ActionEnv,
    popover: &gtk4::Popover,
    force_kill_btn: &gtk4::Button,
    refresh_slot: &ProcRefreshWeakSlot,
    disp_name: &str,
) {
    let (target, loc) = (env.target, env.loc);
    let popover = popover.downgrade();
    let env = env.clone();
    let slot = refresh_slot.clone();
    let name = disp_name.to_owned();
    force_kill_btn.connect_clicked(move |_| {
        let Some(action) = env.begin() else { return };
        let popover = popover.clone();
        let request = env.clone();
        let slot = slot.clone();
        let Some(root) = env.root_w.upgrade() else {
            return;
        };
        action.confirm_inline(
            &root,
            &format_kill_confirm_heading(loc, &name, target.pid()),
            tr(
                loc,
                "将立即强制终止此进程，未保存的数据会丢失。",
                "This force quits the process immediately. Unsaved work will be lost.",
            ),
            tr(loc, "强制终止", "Force Kill"),
            move |action| {
                let complete = request.clone();
                request.coord.spawn_scoped(
                    &request.rt,
                    process_job(loc, move || target.signal(UserSignal::Kill)),
                    move |result| {
                        drop(action);
                        let message = match result {
                            Ok(()) => format_kill_ok_msg(loc, target.pid()),
                            Err(error) => format_kill_err_msg(loc, &error),
                        };
                        complete.publish_feedback(&message, false);
                        if let Some(callback) = slot.upgrade().and_then(|s| s.borrow().clone()) {
                            callback();
                        }
                    },
                );
                // Close only after dispatch. A rejected or cancelled review
                // leaves the controls available and the popover intact.
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            },
        );
    });
}
