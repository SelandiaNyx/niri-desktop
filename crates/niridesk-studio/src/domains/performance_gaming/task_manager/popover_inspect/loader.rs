//! Async `/proc/<pid>` detail and resource loader for the per-process manage popover.
//!
//! - **Owns**: `build_reload_detail_fn`, dispatching `inspect_process_detail` and
//!   `inspect_process_resources` on Tokio's blocking pool via `DomainCoordinator::spawn_scoped`
//!   and updating detail labels and preset pill active states on completion.
//! - **Does NOT own**: Disk I/O / FD / socket widget population (`resources_ui`), pure
//!   formatters (`formatters`), or mutating process actions (`popover_actions`).
//! - **Safety**: Guards completion callbacks with `root.downgrade()` so destroyed popovers
//!   never receive stale updates; keeps GTK main thread free of synchronous `/proc` I/O.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ProcessDetailInfo, ProcessFdAccess, ProcessIoAccess, ProcessResourceInspection,
    inspect_process_detail, inspect_process_resources, parse_linux_cpulist,
};

use super::formatters::format_nice_value;
use super::resources_ui::{ResourceTargets, apply_process_resources};
use super::{AffinityPresetButtons, PopoverInspectWidgets};
use crate::domains::{BadgeKind, set_badge_state, set_pill_active};
use crate::i18n_helpers::format_bytes_compact;

struct DetailTargets {
    detail_badge: gtk4::Label,
    sub_lbl: gtk4::Label,
    pid_val: gtk4::Label,
    ppid_val: gtk4::Label,
    threads_val: gtk4::Label,
    nice_val: gtk4::Label,
    state_val: gtk4::Label,
    rss_val: gtk4::Label,
    cpus_val: gtk4::Label,
    cgroup_val: gtk4::Label,
    prio_btns: Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
    aff_btns: AffinityPresetButtons,
    pause_btn: gtk4::Button,
    resume_btn: gtk4::Button,
}

fn apply_process_detail(
    targets: &DetailTargets,
    res: Result<ProcessDetailInfo, String>,
    loc: UiLocale,
) {
    match res {
        Ok(info) => {
            let is_stopped = info.state.trim_start().starts_with(['T', 't']);
            if is_stopped {
                set_badge_state(
                    &targets.detail_badge,
                    BadgeKind::Warn,
                    tr(loc, "已暂停", "Paused"),
                );
            } else {
                set_badge_state(
                    &targets.detail_badge,
                    BadgeKind::Ok,
                    tr(loc, "运行中", "Active"),
                );
            }
            set_pill_active(&targets.pause_btn, is_stopped);
            set_pill_active(&targets.resume_btn, false);

            if let Some(ref exe) = info.exe_path
                && !exe.trim().is_empty()
            {
                targets.sub_lbl.set_text(exe);
                targets.sub_lbl.set_tooltip_text(Some(exe));
            } else if !info.cmdline.trim().is_empty() {
                targets.sub_lbl.set_text(&info.cmdline);
                targets.sub_lbl.set_tooltip_text(Some(&info.cmdline));
            }

            targets.pid_val.set_text(&info.pid.to_string());
            targets.ppid_val.set_text(&info.ppid.to_string());
            targets.threads_val.set_text(&info.threads.to_string());
            targets.nice_val.set_text(&format_nice_value(info.nice));
            targets.state_val.set_text(&info.state);
            targets
                .rss_val
                .set_text(&format_bytes_compact(info.vm_rss_kib.saturating_mul(1024)));

            let cpus_txt = if info.cpus_allowed_list.is_empty() {
                "—"
            } else {
                &info.cpus_allowed_list
            };
            targets.cpus_val.set_text(cpus_txt);
            targets.cpus_val.set_tooltip_text(Some(cpus_txt));

            let cg_txt = if info.cgroup_path.is_empty() {
                "—"
            } else {
                &info.cgroup_path
            };
            targets.cgroup_val.set_text(cg_txt);
            targets.cgroup_val.set_tooltip_text(Some(cg_txt));

            for (preset_nice, b) in targets.prio_btns.borrow().iter() {
                set_pill_active(b, *preset_nice == info.nice);
            }
            let cur_cpus = parse_linux_cpulist(&info.cpus_allowed_list);
            for (_, preset_cpus, b) in targets.aff_btns.borrow().iter() {
                set_pill_active(b, !cur_cpus.is_empty() && cur_cpus == *preset_cpus);
            }
        }
        Err(err) => {
            set_badge_state(
                &targets.detail_badge,
                BadgeKind::Err,
                tr(loc, "不可用", "Unavailable"),
            );
            targets.state_val.set_text(&err);
        }
    }
}

pub(in crate::domains::performance_gaming::task_manager) fn build_reload_detail_fn(
    w: PopoverInspectWidgets<'_>,
) -> Rc<dyn Fn()> {
    let rt_c = w.rt.clone();
    let coord_c = w.coord.clone();
    let root_w = w.root.downgrade();
    let detail_seed = Rc::new(DetailTargets {
        detail_badge: w.detail_badge.clone(),
        sub_lbl: w.sub_lbl.clone(),
        pid_val: w.pid_val.clone(),
        ppid_val: w.ppid_val.clone(),
        threads_val: w.threads_val.clone(),
        nice_val: w.nice_val.clone(),
        state_val: w.state_val.clone(),
        rss_val: w.rss_val.clone(),
        cpus_val: w.cpus_val.clone(),
        cgroup_val: w.cgroup_val.clone(),
        prio_btns: Rc::clone(w.prio_btns),
        aff_btns: Rc::clone(w.aff_btns),
        pause_btn: w.pause_btn.clone(),
        resume_btn: w.resume_btn.clone(),
    });
    let resource_seed = Rc::new(ResourceTargets {
        io_fd_badge: w.io_fd_badge.clone(),
        disk_io_val: w.disk_io_val.clone(),
        char_io_val: w.char_io_val.clone(),
        fd_flow: w.fd_flow.clone(),
        dev_paths_lbl: w.dev_paths_lbl.clone(),
        io_fd_note_lbl: w.io_fd_note_lbl.clone(),
        sock_badge: w.sock_badge.clone(),
        sock_list_box: w.sock_list_box.clone(),
    });
    let target_pid = w.target_pid;
    let target = w.target;
    let generation = Rc::new(std::cell::Cell::new(0_u64));
    let loc = w.loc;

    Rc::new(move || {
        let serial = generation.get().wrapping_add(1);
        generation.set(serial);
        let latest = Rc::clone(&generation);
        set_badge_state(
            &detail_seed.detail_badge,
            BadgeKind::Neutral,
            tr(loc, "读取中…", "Loading..."),
        );
        set_badge_state(
            &resource_seed.io_fd_badge,
            BadgeKind::Neutral,
            tr(loc, "读取中…", "Loading..."),
        );
        let root_chk = root_w.clone();
        let detail_fin = Rc::clone(&detail_seed);
        let resource_fin = Rc::clone(&resource_seed);

        coord_c.spawn_scoped(
            &rt_c,
            crate::domains::process_actions::process_job(loc, move || {
                if let Some(t) = target { t.verify()?; }
                let detail = inspect_process_detail(target_pid).map_err(|_| {
                    tr(loc, "无法读取进程详情。", "Cannot read process details.").to_owned()
                });
                let resources = inspect_process_resources(target_pid);
                if let Some(t) = target { t.verify()?; }
                Ok((detail, resources))
            }),
            move |joined: Result<
                (Result<ProcessDetailInfo, String>, ProcessResourceInspection),
                String,
            >| {
                if latest.get() != serial || root_chk.upgrade().is_none() {
                    return;
                }
                let (res, resources) = match joined {
                    Ok(pair) => pair,
                    Err(err) => (
                        Err(err),
                        ProcessResourceInspection {
                            pid: target_pid,
                            io: ProcessIoAccess::NotFound,
                            fds: ProcessFdAccess::NotFound,
                        },
                    ),
                };

                apply_process_detail(&detail_fin, res, loc);
                apply_process_resources(&resource_fin, &resources, loc);
            },
        );
    })
}
