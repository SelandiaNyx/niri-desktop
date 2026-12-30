//! Reused by the existing fonts and accessibility cards. Explicitly choose
//! one destination, review the exact value and scope, then confirm separately.
//! No I/O during construction or when a dropdown selection changes.

mod copy;
mod local;
mod model;
#[cfg(test)]
mod tests;

use crate::{
    desktop_settings::{self, Key, Receipt, Value},
    domains::DomainCoordinator,
    runtime::{AppearanceStatus, StudioRuntime},
};
use gtk4::prelude::*;
use libadwaita::{AlertDialog, prelude::*};
pub(super) use model::Draft;
use model::{Mode, Plan, Problem, Target, Task};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};

#[derive(Default)]
struct Lane {
    epoch: Cell<u64>,
    writing: Cell<bool>,
    saving_local: Cell<bool>,
    undo: RefCell<BTreeMap<Key, Receipt>>,
}

#[derive(Clone)]
pub(super) struct Reviewer {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    status: glib::WeakRef<gtk4::Label>,
    lane: Rc<Lane>,
    loc: UiLocale,
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_max_width_chars(48);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label
}

fn base(title: &str, l: UiLocale) -> AlertDialog {
    let dialog = AlertDialog::builder()
        .heading(title)
        .heading_use_markup(false)
        .body_use_markup(false)
        .build();
    dialog.add_response("cancel", tr(l, "取消", "Cancel"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

fn destination_dialog(draft: &Draft, loc: UiLocale) -> (AlertDialog, Rc<Cell<Target>>) {
    let dialog = base(copy::title(draft.key, loc), loc);
    dialog.set_body(tr(
        loc,
        "选择要查看的设置。每次只更改一处。",
        "Choose one destination to review. Each action affects only that destination.",
    ));
    let choices = Target::options(draft.key);
    let current = Rc::new(Cell::new(choices[0]));
    let names = choices
        .iter()
        .map(|x| copy::name(*x, loc))
        .collect::<Vec<_>>();
    let picker = gtk4::DropDown::from_strings(&names);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    content.append(&picker);
    let note = caption(copy::scope(current.get(), draft.key, loc));
    content.append(&note);
    if draft.value.is_none() {
        content.append(&caption(tr(
            loc,
            "此项缺少可用资源，仍可检查能否撤销或恢复默认值。",
            "No resource to apply. Undo and reset can still be reviewed.",
        )));
    }
    dialog.set_extra_child(Some(&content));
    dialog.add_response("undo", tr(loc, "预览撤销", "Review undo"));
    dialog.add_response("reset", tr(loc, "预览重置", "Review reset"));
    dialog.add_response("save", tr(loc, "预览", "Review"));
    dialog.set_response_enabled("save", draft.value.is_some());
    dialog.set_response_enabled("reset", current.get() == Target::Session);
    dialog.set_response_appearance("save", libadwaita::ResponseAppearance::Suggested);
    let weak = dialog.downgrade();
    let selected = current.clone();
    let caption = note.downgrade();
    let key = draft.key;
    picker.connect_selected_notify(move |picker| {
        let Some(&choice) = choices.get(picker.selected() as usize) else {
            return;
        };
        selected.set(choice);
        if let Some(note) = caption.upgrade() {
            note.set_text(copy::scope(choice, key, loc));
        }
        if let Some(dialog) = weak.upgrade() {
            dialog.set_response_enabled("reset", choice == Target::Session);
        }
    });
    (dialog, current)
}

fn confirmation(plan: &Plan, loc: UiLocale, read_only: bool) -> AlertDialog {
    let title = format!(
        "{} · {}",
        copy::title(plan.key, loc),
        copy::name(plan.destination, loc)
    );
    let dialog = base(&title, loc);
    let details = caption(&plan.text);
    details.add_css_class("nd-user-content");
    details.set_selectable(true);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_height(true)
        .max_content_height(340)
        .child(&details)
        .build();
    dialog.set_extra_child(Some(&scroller));
    if !read_only && plan.task.is_some() {
        dialog.add_response("commit", copy::accept(plan.mode, loc));
        dialog.set_response_appearance("commit", libadwaita::ResponseAppearance::Suggested);
    }
    dialog
}

impl Reviewer {
    pub(super) fn new(
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        status: &gtk4::Label,
        loc: UiLocale,
    ) -> Self {
        let lane = Rc::new(Lane::default());
        // The editor also notifies us about color and layout saves. The
        // status on this card belongs exclusively to its own operation.
        let weak = Rc::downgrade(&lane);
        let target = status.downgrade();
        let listener: Rc<dyn Fn(AppearanceStatus, bool)> = Rc::new(move |stage, _| {
            let Some(active) = weak.upgrade().filter(|lane| lane.saving_local.get()) else {
                return;
            };
            active.writing.set(stage.busy());
            active.saving_local.set(stage.busy());
            if let Some(label) = target.upgrade() {
                label.set_text(stage.message(loc));
            }
        });
        runtime.appearance.on_status(&listener);
        status.connect_destroy(move |_| {
            let _lease = &listener;
        });
        Self {
            runtime: runtime.clone(),
            coord: coord.clone(),
            status: status.downgrade(),
            lane,
            loc,
        }
    }

    fn report(&self, message: &str) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(message);
        }
    }
    fn fail(&self, problem: Problem) {
        let message = copy::problem(problem, self.loc);
        self.report(message);
        self.coord.toast(message);
    }

    pub(super) fn show(&self, source: &gtk4::Button, draft: Draft) {
        if !source.is_mapped() {
            return;
        }
        if self.lane.writing.get() {
            self.fail(Problem::Stale);
            return;
        }
        let epoch = self.lane.epoch.get().saturating_add(1);
        self.lane.epoch.set(epoch);
        let (dialog, choice) = destination_dialog(&draft, self.loc);
        let this = self.clone();
        let weak = source.downgrade();
        dialog.choose(Some(source), gio::Cancellable::NONE, move |response| {
            let mode = match response.as_str() {
                "save" => Mode::Save,
                "reset" => Mode::Reset,
                "undo" => Mode::Undo,
                _ => return,
            };
            if this.lane.epoch.get() != epoch
                || !weak.upgrade().is_some_and(|button| button.is_mapped())
            {
                return;
            }
            this.inspect(weak, draft, choice.get(), mode, epoch);
        });
    }

    fn inspect(
        &self,
        source: glib::WeakRef<gtk4::Button>,
        draft: Draft,
        target: Target,
        mode: Mode,
        epoch: u64,
    ) {
        let doc = self.runtime.appearance.reviewed();
        let receipt = self.lane.undo.borrow().get(&draft.key).cloned();
        let this = self.clone();
        self.report(tr(
            self.loc,
            "正在核实目标和可撤销记录…",
            "Checking destination and undo history…",
        ));
        self.coord.spawn_scoped(
            &self.runtime,
            model::prepare(
                target,
                draft,
                mode,
                doc,
                receipt,
                self.loc,
                self.runtime.config_mgr.clone(),
            ),
            move |result| {
                if this.lane.epoch.get() != epoch {
                    return;
                }
                let Some(button) = source.upgrade().filter(|b| b.is_mapped()) else {
                    return;
                };
                let mut plan = match result {
                    Ok(p) => p,
                    Err(error) => {
                        this.fail(error);
                        return;
                    }
                };
                this.report(tr(
                    this.loc,
                    "预览完成，尚未更改。",
                    "Review ready. Nothing changed.",
                ));
                let dialog = confirmation(&plan, this.loc, this.runtime.read_only_mode);
                dialog.choose(Some(&button), gio::Cancellable::NONE, move |answer| {
                    if answer != "commit"
                        || this.runtime.read_only_mode
                        || this.lane.epoch.get() != epoch
                        || !source.upgrade().is_some_and(|b| b.is_mapped())
                    {
                        return;
                    }
                    if let Some(task) = plan.task.take() {
                        this.apply(plan, task);
                    }
                });
            },
        );
    }

    fn apply(&self, plan: Plan, task: Task) {
        if self.runtime.read_only_mode || self.lane.writing.get() {
            return;
        }
        if let Task::Local { doc, change } = task {
            if !self
                .runtime
                .appearance
                .reviewed()
                .is_some_and(|active| Arc::ptr_eq(&doc, &active))
            {
                self.fail(Problem::Stale);
                return;
            }
            self.lane.saving_local.set(true);
            if let Some(asset) = change {
                self.runtime.select_appearance_asset(&self.coord, asset);
            } else {
                self.runtime.undo_appearance();
            }
            // The shared editor reports Saving synchronously on acceptance.
            if !self.lane.writing.get() {
                self.lane.saving_local.set(false);
            }
            return;
        }
        self.lane.writing.set(true);
        self.report(tr(self.loc, "正在保存并核对结果…", "Saving and verifying…"));
        let this = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, commit(task), move |result| {
                this.lane.writing.set(false);
                match result {
                    Err(error) => this.fail(error),
                    Ok(receipt) => {
                        if let Some(undo) = receipt {
                            if plan.mode == Mode::Undo {
                                this.lane.undo.borrow_mut().remove(&plan.key);
                            } else {
                                this.lane.undo.borrow_mut().insert(plan.key, undo);
                            }
                        }
                        let message = copy::complete(plan.destination, plan.mode, this.loc);
                        this.report(message);
                        this.coord.toast(message);
                    }
                }
            });
    }
}

async fn commit(task: Task) -> Result<Option<Receipt>, Problem> {
    match task {
        Task::Local { .. } => Err(Problem::Unavailable),
        Task::File(file) => file.commit().await.map_err(Problem::File).map(|_| None),
        Task::Session { prior, next } => desktop_settings::commit(prior, next)
            .await
            .map(Some)
            .map_err(Problem::Session),
    }
}
