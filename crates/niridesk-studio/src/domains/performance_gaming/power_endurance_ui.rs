//! Existing perf-power-endurance card. Opening a page, changing its
//! locale or searching never probes a driver. A manual check builds
//! one snapshot. Unmap invalidates confirmations and signals in-flight
//! authorization before its COMMIT. No automatic refresh or boot write.

mod controls;
mod copy;
mod diagnostics;
#[cfg(test)]
mod tests;

use crate::{
    domains::{
        DomainCoordinator, build_list, build_section_card, clear_box_children, make_pill_button,
    },
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::power_endurance::{
    self, Action, Block, Controller, Issue, PolicyIssue, Report, Rule, Selection,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn build_power_endurance_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    assemble(runtime, coord, loc).0
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_width_chars(1);
    label
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<Panel>) {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "电池续航与平台档位",
            "Battery endurance & platform profiles",
        ),
        Some(tr(
            loc,
            "按需读取电池、功耗传感器和固件，可能短暂唤醒设备。只调整所选控制器的当前档位。",
            "Check batteries, power sensors and firmware on request. This may briefly wake devices. Changes target one controller.",
        )),
    );
    let check = make_pill_button(tr(loc, "检查电源", "Check power"), false);
    actions.append(&check);
    let status = caption("");
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&status);
    body.append(&rows);
    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        check: check.downgrade(),
        status,
        rows,
        generation: Cell::new(0),
        prompt: Cell::new(0),
        active: RefCell::new(None),
    });
    panel.clear();
    // The header owns the panel. Descendant actions and callbacks use
    // weak references so removing a page can discard it immediately.
    let owner = panel.clone();
    check.connect_clicked(move |_| owner.start(None));
    let weak = Rc::downgrade(&panel);
    card.connect_unmap(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.clear();
        }
    });
    (card, panel)
}

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    check: glib::WeakRef<gtk4::Button>,
    status: gtk4::Label,
    rows: gtk4::Box,
    generation: Cell<u64>,
    prompt: Cell<u64>,
    active: RefCell<Option<Arc<AtomicBool>>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(active) = self.active.get_mut().take() {
            active.store(false, Ordering::Release);
        }
    }
}

type Outcome = Option<Result<Selection, Issue>>;

impl Panel {
    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if let Some(active) = self.active.borrow_mut().take() {
            active.store(false, Ordering::Release);
        }
        if let Some(check) = self.check.upgrade() {
            check.set_sensitive(true);
        }
        self.status.set_text("");
        self.status.set_visible(false);
        clear_box_children(&self.rows);
        self.rows.set_visible(false);
    }

    fn start(self: &Rc<Self>, approved: Option<(Action, Selection)>) {
        let Some(check) = self.check.upgrade().filter(|v| v.is_mapped()) else {
            return;
        };
        if self.active.borrow().is_some() || (approved.is_some() && self.rt.read_only_mode) {
            return;
        }
        self.clear();
        let active = Arc::new(AtomicBool::new(true));
        self.active.replace(Some(active.clone()));
        let generation = self.generation.get();
        check.set_sensitive(false);
        self.status.set_text(if approved.is_some() {
            tr(
                self.loc,
                "正在复核档位和管理服务，并等待授权…",
                "Checking the profile and power managers before authorization…",
            )
        } else {
            tr(self.loc, "正在读取电源状态…", "Reading power status…")
        });
        self.status.set_visible(true);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                let outcome = match approved {
                    Some((action, choice)) => Some(
                        action
                            .apply(choice.clone(), active.clone())
                            .await
                            .map(|()| choice),
                    ),
                    None => None,
                };
                let report = tokio::task::spawn_blocking(move || {
                    active
                        .load(Ordering::Acquire)
                        .then(power_endurance::inspect)
                })
                .await
                .ok()
                .flatten()
                .ok_or(Issue::Unavailable);
                (outcome, report)
            },
            move |(outcome, report)| {
                let Some(panel) = weak.upgrade() else {
                    return;
                };
                if panel.generation.get() == generation
                    && panel
                        .check
                        .upgrade()
                        .is_some_and(|button| button.is_mapped())
                {
                    panel.show(outcome, report);
                }
            },
        );
    }

    fn show(self: &Rc<Self>, outcome: Outcome, report: Result<Report, Issue>) {
        self.clear();
        let loc = self.loc;
        let status = match outcome {
            Some(Ok(Selection::Undo)) => tr(
                loc,
                "已撤销，并核实了当时的档位。",
                "Previous profile restored and verified at the time of the change.",
            ),
            Some(Ok(_)) => tr(
                loc,
                "已更改，并核实了当时的档位。",
                "Profile applied and verified at the time of the change.",
            ),
            Some(Err(issue)) => copy::problem(loc, issue),
            None => tr(loc, "显示上次检查结果。", "Showing the last check."),
        };
        self.status.set_text(status);
        self.status.set_visible(true);
        self.rows.set_visible(true);
        let report = match report {
            Ok(report) => report,
            Err(_) => {
                self.rows.append(&caption(tr(
                    loc,
                    "未能读取电源状态，请重新检查。",
                    "Unable to read power status. Check again.",
                )));
                return;
            }
        };
        if let Some(text) = copy::historical(loc, report.diagnostics.legacy) {
            self.rows.append(&caption(text));
        }
        self.rows
            .append(&diagnostics::summary(loc, &report.diagnostics));
        let legacy = report.diagnostics.legacy;
        self.controls(report.controllers, legacy);
        self.rows
            .append(&diagnostics::details(loc, &report.diagnostics));
    }
}
