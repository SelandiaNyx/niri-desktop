//! Reviewed reset and recovery in the registered kdl-snapshots card.
//! The same busy gate also protects the snapshot controls. No state lookup,
//! validation, file I/O, program invocation or IPC runs on the GTK thread.

mod copy;
mod dialog;
#[cfg(test)]
mod tests;

use super::super::ConfigsAuditHooks;
use crate::{
    domains::{DomainCoordinator, make_pill_button},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FactoryAction, FactoryReview, FactoryScope};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
struct Gate {
    revision: Cell<u64>,
    cancellation: RefCell<Option<Arc<AtomicBool>>>,
}

impl Gate {
    fn invalidate(&self) {
        self.revision.set(self.revision.get().saturating_add(1));
        if let Some(previous) = self.cancellation.borrow_mut().take() {
            previous.store(true, Ordering::Release);
        }
    }

    fn begin(&self) -> (u64, Arc<AtomicBool>) {
        self.invalidate();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancellation.replace(Some(cancelled.clone()));
        (self.revision.get(), cancelled)
    }

    fn current(&self, ticket: u64) -> bool {
        self.revision.get() == ticket && self.cancellation.borrow().is_some()
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.invalidate();
    }
}

type Checks = Vec<(FactoryScope, glib::WeakRef<gtk4::CheckButton>)>;

struct View {
    loc: UiLocale,
    rt: StudioRuntime,
    coord: DomainCoordinator,
    hooks: ConfigsAuditHooks,
    status: glib::WeakRef<gtk4::Label>,
    checks: Checks,
    busy: Rc<Cell<bool>>,
    rebuild: Rc<dyn Fn()>,
    gate: Rc<Gate>,
}

impl View {
    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.status.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
        }
    }

    fn finish(&self) {
        self.busy.set(false);
        (self.rebuild)();
    }

    fn prepare(self: &Rc<Self>, action: FactoryAction) {
        if self.busy.get() {
            return;
        }
        let scopes = selected(&self.checks);
        let loc = self.loc;
        if scopes.is_empty() {
            self.message(
                tr(
                    loc,
                    "请先选择一项或多项设置。",
                    "Choose at least one group first.",
                ),
                false,
            );
            return;
        }
        let (ticket, cancelled) = self.gate.begin();
        self.busy.set(true);
        (self.rebuild)();
        self.message(
            tr(loc, "正在核对所选设置…", "Checking selected settings…"),
            false,
        );
        let view = Rc::clone(self);
        self.coord.spawn_scoped(
            &self.rt,
            FactoryReview::inspect(self.rt.niri_root_config.clone(), action, scopes),
            move |result| {
                if !view.gate.current(ticket) {
                    view.finish();
                    return;
                }
                match result {
                    Ok(review) => view.show(ticket, cancelled, review),
                    Err(issue) => {
                        view.finish();
                        view.message(copy::error(issue, loc), true);
                    }
                }
            },
        );
    }

    fn show(self: &Rc<Self>, ticket: u64, cancelled: Arc<AtomicBool>, review: FactoryReview) {
        let Some(window) = self
            .status
            .upgrade()
            .filter(|l| l.is_mapped())
            .and_then(|label| label.root())
            .and_then(|root| root.downcast::<gtk4::Window>().ok())
        else {
            self.finish();
            return;
        };
        let loc = self.loc;
        let commit = !self.rt.read_only_mode && review.count() > 0;
        let dialog = dialog::build(&review, self.rt.read_only_mode, loc);
        let view = Rc::clone(self);
        dialog.choose(
            Some(&window),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                if !view.gate.current(ticket) {
                    view.finish();
                    return;
                }
                if response != "apply"
                    || !commit
                    || selected(&view.checks)
                        != review.items().iter().map(|i| i.scope).collect::<Vec<_>>()
                {
                    view.finish();
                    view.message(
                        tr(
                            loc,
                            "已关闭预览，未更改设置。",
                            "Preview closed. No settings changed.",
                        ),
                        false,
                    );
                    return;
                }
                view.message(
                    tr(
                        loc,
                        "正在保存并核对结果…",
                        "Saving and checking the result…",
                    ),
                    false,
                );
                let done = Rc::clone(&view);
                let action = review.action();
                view.coord
                    .spawn_scoped(&view.rt, review.apply(cancelled), move |result| {
                        done.finish();
                        if !done.gate.current(ticket) {
                            return;
                        }
                        match result {
                            Ok(scopes) => {
                                // Refresh only our controls. No performance holds,
                                // notification reload or live power transition is
                                // implied by resetting a saved user preference.
                                if scopes.contains(&FactoryScope::Appearance) {
                                    done.rt.refresh_appearance();
                                }
                                if !done.coord.editor_dirty.get() {
                                    done.hooks.trigger_reload_active_editor();
                                }
                                done.message(&copy::success(action, scopes.len(), loc), false);
                            }
                            Err(issue) => done.message(copy::error(issue, loc), true),
                        }
                    });
            },
        );
    }
}

fn selected(checks: &Checks) -> Vec<FactoryScope> {
    checks
        .iter()
        .filter_map(|(scope, weak)| weak.upgrade().filter(|w| w.is_active()).map(|_| *scope))
        .collect()
}

fn label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_natural_wrap_mode(gtk4::NaturalWrapMode::None);
    label.add_css_class("nd-caption");
    label
}

fn controls(panel: &gtk4::Box, loc: UiLocale) -> (Checks, gtk4::Button, gtk4::Button, gtk4::Label) {
    panel.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    panel.append(&label(tr(loc,
        "按范围恢复默认值。仅重置已存在的受管设置，保留显示器、设备、启动命令及自定义项目。每组可撤销最近一次重置。",
        "Reset existing managed settings only. Displays, hardware, startup commands and custom entries stay intact. Each group has its own last reset to undo.",
    )));
    let choices = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(5)
        .row_spacing(4)
        .column_spacing(8)
        .selection_mode(gtk4::SelectionMode::None)
        .build();
    let mut checks = Vec::new();
    for scope in FactoryScope::ALL {
        let button = gtk4::CheckButton::with_label(copy::name(scope, loc));
        choices.insert(&button, -1);
        checks.push((scope, button.downgrade()));
    }
    panel.append(&choices);
    let row = gtk4::FlowBox::builder()
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(4)
        .selection_mode(gtk4::SelectionMode::None)
        .build();
    let select = make_pill_button(tr(loc, "全选", "Select all"), false);
    let all = checks.clone();
    select.connect_clicked(move |_| {
        for (_, check) in &all {
            if let Some(check) = check.upgrade() {
                check.set_active(true);
            }
        }
    });
    let reset = make_pill_button(tr(loc, "预览重置", "Preview reset"), false);
    let undo = make_pill_button(tr(loc, "预览撤销", "Preview undo"), false);
    for button in [&select, &reset, &undo] {
        row.insert(button, -1);
    }
    panel.append(&row);
    let status = label(tr(
        loc,
        "预览后再确认要保存的更改。",
        "Review the changes before saving.",
    ));
    panel.append(&status);
    (checks, reset, undo, status)
}

pub(super) fn append_factory_reset_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    panel: &gtk4::Box,
    busy: &Rc<Cell<bool>>,
    rebuild: &Rc<dyn Fn()>,
    loc: UiLocale,
) {
    let (checks, reset, undo, status) = controls(panel, loc);
    let gate = Rc::new(Gate::default());
    let view = Rc::new(View {
        loc,
        rt: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        status: status.downgrade(),
        checks,
        busy: busy.clone(),
        rebuild: rebuild.clone(),
        gate: gate.clone(),
    });
    for (button, action) in [(reset, FactoryAction::Reset), (undo, FactoryAction::Undo)] {
        let view = view.clone();
        button.connect_clicked(move |_| view.prepare(action));
    }
    let status = status.downgrade();
    panel.connect_unmap(move |_| {
        gate.invalidate();
        if let Some(status) = status.upgrade() {
            status.set_text(tr(
                loc,
                "再次预览以核对最新设置。",
                "Preview again to check the latest settings.",
            ));
        }
    });
}
