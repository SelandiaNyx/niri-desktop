//! Process signal action wiring (`SIGSTOP`, `SIGCONT`, and `SIGKILL`) for the popover.
//!
//! - **Owns**: Pause/resume button handlers (`suspend_or_resume_process`) and force-kill button
//!   wiring (`terminate_user_process`), including destructive confirmation prompts and popover
//!   dismissal/list refresh on kill.
//! - **Does NOT own**: Priority (`nice`) changes, CPU affinity presets, or process row discovery.
//! - **Safety**: Both `SIGSTOP` and `SIGKILL` require `confirm_destructive`; `read_only_mode` and
//!   shared `op_busy` are re-checked both before opening the dialog and inside the accept callback;
//!   `WeakRef` guards protect popover widgets and the parent list refresh slot.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{suspend_or_resume_process, terminate_user_process};

use super::super::ProcRefreshWeakSlot;
use super::feedback::{
    ActionEnv, format_kill_confirm_heading, format_kill_err_msg, format_kill_ok_msg,
    format_pause_confirm_heading, format_state_err_msg, format_state_ok_msg,
};
use crate::domains::confirm_destructive;

/// Freezing a process (`SIGSTOP`) may stall desktop/audio/app UIs and requires confirmation.
pub(super) const fn requires_state_confirmation(suspend: bool) -> bool {
    suspend
}

pub(super) fn wire_state_actions(
    env: &ActionEnv,
    menu_btn: &gtk4::MenuButton,
    pause_btn: &gtk4::Button,
    resume_btn: &gtk4::Button,
    disp_name: &str,
) {
    let target_pid = env.target_pid;
    let loc = env.loc;

    for (btn_ref, suspend) in [(pause_btn, true), (resume_btn, false)] {
        let mb_w = menu_btn.downgrade();
        let ro = env.rt.read_only_mode;
        let busy_chk = Rc::clone(&env.op_busy);
        let name_c = disp_name.to_string();
        let env_c = env.clone();

        let run_state_op = Rc::new(move || {
            if env_c.rt.read_only_mode || env_c.op_busy.replace(true) {
                return;
            }
            (env_c.set_controls_sensitive)(false);

            let env_fin = env_c.clone();
            env_c.coord.spawn_scoped(
                &env_c.rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        suspend_or_resume_process(target_pid, suspend).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    env_fin.op_busy.set(false);
                    (env_fin.set_controls_sensitive)(true);
                    match res {
                        Ok(()) => {
                            env_fin.dirty_flag.set(true);
                            let msg = format_state_ok_msg(loc, target_pid, suspend);
                            env_fin.publish_feedback(&msg, true);
                        }
                        Err(err) => {
                            let msg = format_state_err_msg(loc, &err);
                            env_fin.publish_feedback(&msg, false);
                        }
                    }
                },
            );
        });

        btn_ref.connect_clicked(move |_| {
            if ro || busy_chk.get() {
                return;
            }
            if requires_state_confirmation(suspend) {
                let heading = format_pause_confirm_heading(loc, &name_c, target_pid);
                let body = tr(
                    loc,
                    "将发送 SIGSTOP 冻结该进程；若涉及合成器、音频服务或窗口应用，界面可能失去响应，可随时点击恢复。",
                    "Sends SIGSTOP to freeze this process. Pausing desktop, audio, or app processes may freeze UI until resumed.",
                );
                let exec_fn = Rc::clone(&run_state_op);
                let parent = mb_w.upgrade();
                confirm_destructive(
                    parent.as_ref(),
                    &heading,
                    body,
                    tr(loc, "暂停进程", "Pause Process"),
                    move || exec_fn(),
                );
            } else {
                run_state_op();
            }
        });
    }
}

pub(super) fn wire_force_kill_action(
    env: &ActionEnv,
    menu_btn: &gtk4::MenuButton,
    popover: &gtk4::Popover,
    force_kill_btn: &gtk4::Button,
    refresh_slot: &ProcRefreshWeakSlot,
    disp_name: &str,
) {
    let mb_w = menu_btn.downgrade();
    let pop_w = popover.downgrade();
    let env_c = env.clone();
    let slot_c = refresh_slot.clone();
    let name_c = disp_name.to_string();
    let target_pid = env.target_pid;
    let loc = env.loc;

    force_kill_btn.connect_clicked(move |_| {
        if env_c.rt.read_only_mode || env_c.op_busy.get() {
            return;
        }
        let heading = format_kill_confirm_heading(loc, &name_c, target_pid);
        let body = tr(
            loc,
            "将立即向该用户进程发送不可捕获的强制终止信号，未保存数据将立即丢失。",
            "This sends SIGKILL to terminate the process immediately; unsaved data will be lost.",
        );
        let accept = tr(loc, "强制终止", "Force Kill");

        let pop_done = pop_w.clone();
        let env_run = env_c.clone();
        let slot_done = slot_c.clone();

        let parent = mb_w.upgrade();
        confirm_destructive(parent.as_ref(), &heading, body, accept, move || {
            if env_run.rt.read_only_mode || env_run.op_busy.replace(true) {
                return;
            }
            (env_run.set_controls_sensitive)(false);
            if let Some(p) = pop_done.upgrade() {
                p.popdown();
            }

            let env_fin = env_run.clone();
            let slot_fin = slot_done;
            env_run.coord.spawn_scoped(
                &env_run.rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        terminate_user_process(target_pid, true).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    env_fin.op_busy.set(false);
                    (env_fin.set_controls_sensitive)(true);
                    match res {
                        Ok(()) => {
                            let msg = format_kill_ok_msg(loc, target_pid);
                            if let Some(lbl) = env_fin.status_lbl.upgrade() {
                                lbl.set_text(&msg);
                            }
                            env_fin.coord.toast(&msg);
                            if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        }
                        Err(err) => {
                            let msg = format_kill_err_msg(loc, &err);
                            if let Some(lbl) = env_fin.status_lbl.upgrade() {
                                lbl.set_text(&msg);
                            }
                            env_fin.coord.toast(&msg);
                        }
                    }
                },
            );
        });
    });
}
