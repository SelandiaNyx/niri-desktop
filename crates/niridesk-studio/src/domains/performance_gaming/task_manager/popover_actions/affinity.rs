//! Live CPU-affinity preset wiring and lazy background topology probing for the process popover.
//!
//! - **Owns**: Click handlers that pin a target PID to a preset CPU set via
//!   `apply_cpu_affinity_to_pid`, plus deferred off-main-thread `detect_cpu_topology` fallback
//!   when the initial topology snapshot was empty.
//! - **Does NOT own**: Priority (`nice`) changes, SIGSTOP/SIGCONT/SIGKILL dispatch, or preset
//!   layout creation (`popover_inspect`).
//! - **Safety**: Respects `read_only_mode`, gates concurrent operations through shared `op_busy`,
//!   and holds `WeakRef` handles to both the popover root and the affinity `FlowBox` so late
//!   async completions never mutate torn-down widgets.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{CpuTopologyInfo, apply_cpu_affinity_to_pid, detect_cpu_topology};

use super::super::popover_inspect::{AffinityPresetButtons, build_process_affinity_presets};
use super::feedback::{ActionEnv, format_affinity_err_msg, format_affinity_ok_msg};
use crate::domains::make_pill_button;

type WireAffBtnFn = Rc<dyn Fn(&str, Vec<u32>, &gtk4::Button)>;

pub(super) fn wire_affinity_actions(
    env: &ActionEnv,
    is_user_controllable: bool,
    aff_flow: &gtk4::FlowBox,
    aff_btns: &AffinityPresetButtons,
    topo: &CpuTopologyInfo,
) {
    let wire_aff_btn: WireAffBtnFn = {
        let env_c = env.clone();
        Rc::new(move |label: &str, cpus: Vec<u32>, btn: &gtk4::Button| {
            let lbl_c = label.to_string();
            let env_i = env_c.clone();

            btn.connect_clicked(move |_| {
                if env_i.rt.read_only_mode || env_i.op_busy.replace(true) {
                    return;
                }
                (env_i.set_controls_sensitive)(false);

                let cpus_bg = cpus.clone();
                let lbl_fin = lbl_c.clone();
                let env_fin = env_i.clone();
                let target_pid = env_i.target_pid;
                let loc = env_i.loc;

                env_i.coord.spawn_scoped(
                    &env_i.rt,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            apply_cpu_affinity_to_pid(target_pid, &cpus_bg)
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| {
                        env_fin.op_busy.set(false);
                        (env_fin.set_controls_sensitive)(true);
                        match res {
                            Ok(threads_ok) => {
                                env_fin.dirty_flag.set(true);
                                let msg =
                                    format_affinity_ok_msg(loc, target_pid, &lbl_fin, threads_ok);
                                env_fin.publish_feedback(&msg, true);
                            }
                            Err(err) => {
                                let msg = format_affinity_err_msg(loc, &err);
                                env_fin.publish_feedback(&msg, false);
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
        let loc = env.loc;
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
        let busy_chk = Rc::clone(&env.op_busy);
        env.coord.spawn_scoped(
            &env.rt,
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
}
