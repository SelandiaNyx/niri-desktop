//! Dispatch on-demand process inspection only while the popover is mapped.
//! Retire old generations before changing visible labels. Exactly one worker
//! can run per popover, and a burst of refreshes queues one final read.
//! Process identity checks and all procfs reads live on the blocking pool.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::process_ctrl::{ProcessInspection, ProcessObservation, TargetError};

use super::PopoverInspectWidgets;
use super::resources_ui::{ResourceTargets, apply_process_resources};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;
use details::DetailTargets;

mod details;
#[cfg(test)]
mod tests;

#[derive(Default)]
struct Requests {
    busy: Cell<bool>,
    pending: Cell<bool>,
    serial: Cell<u64>,
}

enum Completion {
    Apply,
    Retry,
    Ignore,
}

impl Requests {
    fn retire(&self) {
        self.serial.set(self.serial.get().wrapping_add(1));
        self.pending.set(false);
        // A started read still occupies the lane across a quick hide/show.
    }

    fn begin(&self) -> Option<u64> {
        self.retire();
        if self.busy.replace(true) {
            self.pending.set(true);
            None
        } else {
            Some(self.serial.get())
        }
    }

    fn finish(&self, serial: u64) -> Completion {
        self.busy.set(false);
        if self.pending.replace(false) {
            Completion::Retry
        } else if self.serial.get() == serial {
            Completion::Apply
        } else {
            Completion::Ignore
        }
    }
}

struct Loader {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    root: gtk4::glib::WeakRef<gtk4::Box>,
    detail: DetailTargets,
    resources: ResourceTargets,
    observation: Option<ProcessObservation>,
    loc: UiLocale,
    requests: Requests,
    permit: RefCell<Option<Arc<()>>>,
}

impl Loader {
    fn visible(&self) -> bool {
        self.coord.generation() == self.generation
            && self.root.upgrade().is_some_and(|root| root.is_mapped())
            && !self.rt.gallery
            && !self.rt.read_only_mode
    }

    fn reset(&self, text: &str) {
        self.permit.take();
        self.detail.clear();
        self.resources.clear();
        for label in [&self.detail.detail_badge, &self.resources.io_fd_badge] {
            set_badge_state(label, BadgeKind::Neutral, text);
        }
    }

    fn retire(&self) {
        self.requests.retire();
        self.reset("—");
    }

    fn request(self: &Rc<Self>) {
        if !self.visible() {
            return;
        }
        let loc = self.loc;
        let Some(observation) = self.observation else {
            self.unavailable(tr(
                loc,
                "无法核验进程，请刷新列表。",
                "Cannot identify this process. Refresh the list.",
            ));
            return;
        };
        let serial = self.requests.begin();
        // Revoke queued work immediately. For an in-progress read, discard
        // the entire response before dispatching the one latest request.
        if serial.is_some() || self.permit.borrow().is_some() {
            self.reset(tr(loc, "读取中…", "Loading…"));
        }
        let Some(serial) = serial else {
            return;
        };
        let permit = Arc::new(());
        let active = Arc::downgrade(&permit);
        self.permit.replace(Some(permit));
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            crate::domains::process_actions::process_job(loc, move || {
                if active.strong_count() == 0 {
                    return Err(TargetError::Changed);
                }
                observation.inspect()
            }),
            move |result| {
                if let Some(loader) = weak.upgrade() {
                    loader.finish(serial, result);
                }
            },
        );
    }

    fn finish(self: &Rc<Self>, serial: u64, result: Result<ProcessInspection, String>) {
        self.permit.take();
        let completion = self.requests.finish(serial);
        if !self.visible() {
            return;
        }
        match completion {
            Completion::Retry => self.request(),
            Completion::Ignore => (),
            Completion::Apply => match result {
                Ok(info) => {
                    self.detail.apply(&info, self.loc);
                    apply_process_resources(&self.resources, &info.resources, self.loc);
                }
                Err(err) => self.unavailable(&err),
            },
        }
    }

    fn unavailable(&self, error: &str) {
        self.reset(tr(self.loc, "不可用", "Unavailable"));
        set_badge_state(
            &self.detail.detail_badge,
            BadgeKind::Err,
            tr(self.loc, "不可用", "Unavailable"),
        );
        self.detail.state_val.set_text(error);
        self.detail.state_val.set_tooltip_text(Some(error));
    }
}

pub(in crate::domains::performance_gaming::task_manager) fn build_reload_detail_fn(
    w: PopoverInspectWidgets<'_>,
) -> Rc<dyn Fn()> {
    let loader = Rc::new(Loader {
        rt: w.rt.clone(),
        coord: w.coord.clone(),
        generation: w.coord.generation(),
        root: w.root.downgrade(),
        loc: w.loc,
        observation: w.observation.filter(|o| o.pid() == w.target_pid),
        requests: Requests::default(),
        permit: RefCell::default(),
        detail: DetailTargets {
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
        },
        resources: ResourceTargets {
            io_fd_badge: w.io_fd_badge.clone(),
            disk_io_val: w.disk_io_val.clone(),
            char_io_val: w.char_io_val.clone(),
            fd_flow: w.fd_flow.clone(),
            dev_paths_lbl: w.dev_paths_lbl.clone(),
            io_fd_note_lbl: w.io_fd_note_lbl.clone(),
            sock_badge: w.sock_badge.clone(),
            sock_list_box: w.sock_list_box.clone(),
        },
    });
    // The refresh button owns the reload closure. Neither GTK signals
    // nor the worker keep a closed popover or its process data alive.
    let weak = Rc::downgrade(&loader);
    w.root.connect_map(move |_| {
        if let Some(loader) = weak.upgrade() {
            loader.request();
        }
    });
    let weak = Rc::downgrade(&loader);
    w.root.connect_unmap(move |_| {
        if let Some(loader) = weak.upgrade() {
            loader.retire();
        }
    });
    let weak = Rc::downgrade(&loader);
    w.root.connect_destroy(move |_| {
        if let Some(loader) = weak.upgrade() {
            loader.retire();
        }
    });
    Rc::new(move || loader.request())
}
