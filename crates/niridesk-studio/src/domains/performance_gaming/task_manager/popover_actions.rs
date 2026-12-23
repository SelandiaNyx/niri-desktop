//! Mutating signal/priority/CPU-affinity action wiring for the per-process popover.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTopologyInfo, SystemOpsError, apply_cpu_affinity_to_pid, detect_cpu_topology,
    set_process_nice, suspend_or_resume_process, terminate_user_process,
};

use super::popover_inspect::{AffinityPresetButtons, build_process_affinity_presets, format_nice_value};
use super::ProcRefreshWeakSlot;
use crate::domains::{DomainCoordinator, confirm_destructive, make_pill_button};
use crate::runtime::StudioRuntime;

pub(super) struct PopoverActionsCtx<'a> {
    pub(super) rt: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) menu_btn: &'a gtk4::MenuButton,
    pub(super) status_lbl: &'a gtk4::Label,
    pub(super) popover: &'a gtk4::Popover,
    pub(super) pop_scroller: &'a gtk4::ScrolledWindow,
    pub(super) root: &'a gtk4::Box,
    pub(super) is_user_controllable: bool,
    pub(super) prio_btns: &'a Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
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
    pub(super) target_pid: i32,
    pub(super) disp_name: &'a str,
    pub(super) _is_self: bool,
    pub(super) loc: UiLocale,
}

pub(super) fn wire_popover_actions(ctx: PopoverActionsCtx<'_>) {
    let rt = ctx.rt;
    let coord = ctx.coord;
    let menu_btn = ctx.menu_btn;
    let status_lbl = ctx.status_lbl;
    let popover = ctx.popover;
    let pop_scroller = ctx.pop_scroller;
    let root = ctx.root;
    let is_user_controllable = ctx.is_user_controllable;
    let prio_btns = ctx.prio_btns;
    let aff_flow = ctx.aff_flow;
    let aff_btns = ctx.aff_btns;
    let topo = ctx.topo;
    let pause_btn = ctx.pause_btn;
    let resume_btn = ctx.resume_btn;
    let force_kill_btn = ctx.force_kill_btn;
    let pop_msg_lbl = ctx.pop_msg_lbl;
    let reload_detail = ctx.reload_detail;
    let refresh_slot = ctx.refresh_slot;
    let dirty_flag = ctx.dirty_flag;
    let target_pid = ctx.target_pid;
    let disp_name = ctx.disp_name;
    let _is_self = ctx._is_self;
    let loc = ctx.loc;

    // Gate all mutating popover controls while any async op is in flight to prevent duplicate
    // Polkit dialogs or racing signal requests.
    let op_busy = Rc::new(Cell::new(false));
    let set_controls_sensitive: Rc<dyn Fn(bool)> = {
        let prio_s = Rc::clone(prio_btns);
        let aff_s = Rc::clone(aff_btns);
        let pause_s = pause_btn.clone();
        let resume_s = resume_btn.clone();
        let kill_s = force_kill_btn.clone();
        Rc::new(move |sens: bool| {
            for (_, b) in prio_s.borrow().iter() {
                b.set_sensitive(sens);
            }
            for (_, _, b) in aff_s.borrow().iter() {
                b.set_sensitive(sens);
            }
            pause_s.set_sensitive(sens);
            resume_s.set_sensitive(sens);
            kill_s.set_sensitive(sens);
        })
    };

    type WireAffBtnFn = Rc<dyn Fn(&str, Vec<u32>, &gtk4::Button)>;
    let wire_aff_btn: WireAffBtnFn = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(dirty_flag);
        let reload_c = Rc::clone(reload_detail);
        let busy_c = Rc::clone(&op_busy);
        let sens_c = Rc::clone(&set_controls_sensitive);

        Rc::new(move |label: &str, cpus: Vec<u32>, btn: &gtk4::Button| {
            let lbl_c = label.to_string();
            let cpus_c = cpus;
            let rt_i = rt_c.clone();
            let coord_i = coord_c.clone();
            let st_i = st_c.clone();
            let pop_msg_i = pop_msg_c.clone();
            let root_i = root_w.clone();
            let dirty_i = Rc::clone(&dirty_c);
            let reload_i = Rc::clone(&reload_c);
            let busy_i = Rc::clone(&busy_c);
            let sens_i = Rc::clone(&sens_c);

            btn.connect_clicked(move |_| {
                if rt_i.read_only_mode || busy_i.replace(true) {
                    return;
                }
                sens_i(false);
                let cpus_bg = cpus_c.clone();
                let lbl_fin = lbl_c.clone();
                let coord_fin = coord_i.clone();
                let st_fin = st_i.clone();
                let msg_fin = pop_msg_i.clone();
                let root_chk = root_i.clone();
                let dirty_fin = Rc::clone(&dirty_i);
                let reload_fin = Rc::clone(&reload_i);
                let busy_fin = Rc::clone(&busy_i);
                let sens_fin = Rc::clone(&sens_i);

                coord_i.spawn_scoped(
                    &rt_i,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            apply_cpu_affinity_to_pid(target_pid, &cpus_bg)
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| {
                        busy_fin.set(false);
                        sens_fin(true);
                        match res {
                            Ok(threads_ok) => {
                                dirty_fin.set(true);
                                let msg = match loc {
                                    UiLocale::ZhCn => format!(
                                        "已将进程 PID {target_pid} 绑定至 {lbl_fin}（作用于 {threads_ok} 个线程）。"
                                    ),
                                    UiLocale::EnUs => format!(
                                        "Pinned PID {target_pid} to {lbl_fin} ({threads_ok} threads)."
                                    ),
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if root_chk.upgrade().is_some() {
                                    msg_fin.set_text(&msg);
                                    msg_fin.set_visible(true);
                                    reload_fin();
                                }
                            }
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("即时 CPU 绑核失败：{err}"),
                                    UiLocale::EnUs => format!("Failed pinning CPU cores: {err}"),
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if root_chk.upgrade().is_some() {
                                    msg_fin.set_text(&msg);
                                    msg_fin.set_visible(true);
                                }
                            }
                        }
                    },
                );
            });
        })
    };

    for (label, cpus, btn) in aff_btns.borrow().iter() {
        wire_aff_btn(label, cpus.clone(), btn);
    }

    // If initial topology was empty, probe off the GTK main thread and populate affinity presets.
    if is_user_controllable && topo.all_online_ids.is_empty() {
        let placeholder = gtk4::Label::new(Some(tr(
            loc,
            "正在后台探测 CPU 拓扑…",
            "Probing CPU topology in background...",
        )));
        placeholder.add_css_class("nd-caption");
        placeholder.set_halign(gtk4::Align::Start);
        aff_flow.insert(&placeholder, -1);
        if let Some(child) = aff_flow.last_child() {
            child.set_focusable(false);
        }

        let flow_w = aff_flow.downgrade();
        let aff_store = Rc::clone(aff_btns);
        let wire_cb = Rc::clone(&wire_aff_btn);
        let busy_chk = Rc::clone(&op_busy);
        coord.spawn_scoped(
            rt,
            async move {
                tokio::task::spawn_blocking(detect_cpu_topology)
                    .await
                    .ok()
            },
            move |topo_opt| {
                let Some(flow) = flow_w.upgrade() else {
                    return;
                };
                while let Some(child) = flow.first_child() {
                    flow.remove(&child);
                }
                let Some(detected) = topo_opt else {
                    return;
                };
                for (label, cpus) in build_process_affinity_presets(&detected, loc) {
                    let b = make_pill_button(&label, false);
                    if busy_chk.get() {
                        b.set_sensitive(false);
                    }
                    wire_cb(&label, cpus.clone(), &b);
                    flow.insert(&b, -1);
                    if let Some(child) = flow.last_child() {
                        child.set_focusable(false);
                    }
                    aff_store.borrow_mut().push((label, cpus, b));
                }
            },
        );
    }

    enum ReniceErr {
        Cancelled,
        Failed(String),
    }

    for (preset_nice, btn) in prio_btns.borrow().iter() {
        let target_nice = *preset_nice;
        let mb_c = menu_btn.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(dirty_flag);
        let reload_c = Rc::clone(reload_detail);
        let ref_slot_c = refresh_slot.clone();
        let name_c = disp_name.to_string();
        let busy_c = Rc::clone(&op_busy);
        let sens_c = Rc::clone(&set_controls_sensitive);

        let run_renice = Rc::new(move || {
            if rt_c.read_only_mode || busy_c.replace(true) {
                return;
            }
            sens_c(false);
            if root_w.upgrade().is_some() {
                pop_msg_c.set_text(tr(loc, "正在设置进程优先级…", "Applying process priority..."));
                pop_msg_c.set_visible(true);
            }
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);
            let slot_fin = ref_slot_c.clone();
            let busy_fin = Rc::clone(&busy_c);
            let sens_fin = Rc::clone(&sens_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    set_process_nice(target_pid, target_nice)
                        .await
                        .map_err(|e| match e {
                            SystemOpsError::PermissionDenied(_) => ReniceErr::Cancelled,
                            other => ReniceErr::Failed(other.to_string()),
                        })
                },
                move |res| {
                    busy_fin.set(false);
                    sens_fin(true);
                    match res {
                        Ok(()) => {
                            dirty_fin.set(true);
                            let nice_str = format_nice_value(target_nice);
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已将进程 PID {target_pid} 优先级设为 {nice_str}。")
                                }
                                UiLocale::EnUs => {
                                    format!("Set PID {target_pid} nice priority to {nice_str}.")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                                reload_fin();
                            } else if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        }
                        Err(ReniceErr::Cancelled) => {
                            let msg = tr(
                                loc,
                                "已取消 Polkit 授权，进程优先级未变更。",
                                "Polkit authentication cancelled; priority unchanged.",
                            )
                            .to_string();
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                            }
                        }
                        Err(ReniceErr::Failed(err)) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("调整进程优先级失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed changing process priority: {err}")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                            }
                        }
                    }
                },
            );
        });

        btn.connect_clicked(move |_| {
            if target_nice < 0 {
                let heading = match loc {
                    UiLocale::ZhCn => format!(
                        "将进程 {name_c} (PID {target_pid}) 设为高优先 ({})？",
                        format_nice_value(target_nice)
                    ),
                    UiLocale::EnUs => format!(
                        "Boost {name_c} (PID {target_pid}) to high priority ({})?",
                        format_nice_value(target_nice)
                    ),
                };
                let body = tr(
                    loc,
                    "调高至负优先级数值需要通过 Polkit 管理员授权。",
                    "Setting a negative nice priority requires Polkit administrator authorization.",
                );
                let accept = tr(loc, "授权并应用", "Authorize & Apply");
                let exec_fn = Rc::clone(&run_renice);
                confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                    exec_fn();
                });
            } else {
                run_renice();
            }
        });
    }

    for (btn_ref, suspend) in [(&pause_btn, true), (&resume_btn, false)] {
        let mb_c = menu_btn.clone();
        let name_c = disp_name.to_string();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(dirty_flag);
        let reload_c = Rc::clone(reload_detail);
        let busy_c = Rc::clone(&op_busy);
        let sens_c = Rc::clone(&set_controls_sensitive);

        let run_state_op = Rc::new(move || {
            if rt_c.read_only_mode || busy_c.replace(true) {
                return;
            }
            sens_c(false);
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);
            let busy_fin = Rc::clone(&busy_c);
            let sens_fin = Rc::clone(&sens_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        suspend_or_resume_process(target_pid, suspend).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    busy_fin.set(false);
                    sens_fin(true);
                    match res {
                        Ok(()) => {
                            dirty_fin.set(true);
                            let msg = match (suspend, loc) {
                                (true, UiLocale::ZhCn) => format!("已暂停进程 PID {target_pid}。"),
                                (true, UiLocale::EnUs) => {
                                    format!("Suspended PID {target_pid} (SIGSTOP).")
                                }
                                (false, UiLocale::ZhCn) => format!("已恢复进程 PID {target_pid}。"),
                                (false, UiLocale::EnUs) => {
                                    format!("Resumed PID {target_pid} (SIGCONT).")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                                reload_fin();
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("进程状态切换失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating process state: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                            }
                        }
                    }
                },
            );
        });

        btn_ref.connect_clicked(move |_| {
            if suspend {
                let heading = match loc {
                    UiLocale::ZhCn => format!("暂停进程 {name_c} (PID {target_pid})？"),
                    UiLocale::EnUs => format!("Pause {name_c} (PID {target_pid})?"),
                };
                let body = tr(
                    loc,
                    "将发送 SIGSTOP 冻结该进程；若涉及合成器、音频服务或窗口应用，界面可能失去响应，可随时点击恢复。",
                    "Sends SIGSTOP to freeze this process. Pausing desktop, audio, or app processes may freeze UI until resumed.",
                );
                let exec_fn = Rc::clone(&run_state_op);
                confirm_destructive(
                    Some(&mb_c),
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

    {
        let mb_c = menu_btn.clone();
        let pop_w = popover.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let slot_c = refresh_slot.clone();
        let name_c = disp_name.to_string();
        let busy_c = op_busy;
        let sens_c = set_controls_sensitive;

        force_kill_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode || busy_c.get() {
                return;
            }
            let heading = match loc {
                UiLocale::ZhCn => format!("强制终止进程 {name_c} (PID {target_pid})？"),
                UiLocale::EnUs => format!("Force kill {name_c} (PID {target_pid})?"),
            };
            let body = tr(
                loc,
                "将立即向该用户进程发送不可捕获的强制终止信号，未保存数据将立即丢失。",
                "This sends SIGKILL to terminate the process immediately; unsaved data will be lost.",
            );
            let accept = tr(loc, "强制终止", "Force Kill");

            let pop_done = pop_w.clone();
            let rt_bg = rt_c.clone();
            let coord_done = coord_c.clone();
            let st_done = st_c.clone();
            let slot_done = slot_c.clone();
            let busy_run = Rc::clone(&busy_c);
            let sens_run = Rc::clone(&sens_c);

            confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                if busy_run.replace(true) {
                    return;
                }
                sens_run(false);
                pop_done.popdown();
                let coord_fin = coord_done.clone();
                let st_fin = st_done.clone();
                let slot_fin = slot_done;
                let busy_fin = busy_run;
                let sens_fin = sens_run;
                coord_done.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            terminate_user_process(target_pid, true).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| {
                        busy_fin.set(false);
                        sens_fin(true);
                        match res {
                            Ok(()) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已向进程 PID {target_pid} 发送强制终止信号。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Force killed PID {target_pid} (SIGKILL).")
                                    }
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if let Some(rc) = slot_fin.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                            }
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("强制终止进程失败：{err}"),
                                    UiLocale::EnUs => {
                                        format!("Failed force killing process: {err}")
                                    }
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    popover.set_child(Some(pop_scroller));
}
