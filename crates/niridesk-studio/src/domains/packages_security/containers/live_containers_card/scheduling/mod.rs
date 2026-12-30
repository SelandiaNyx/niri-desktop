//! Run-only CPU controls under the existing local containers card.
//! No implicit engine query. All reads and writes run on a worker. Removing
//! the row or leaving the page revokes an open review and any pending
//! authorization. A dispatched change retains its own readback.

mod copy;
mod editor;
#[cfg(test)]
mod tests;

use super::super::{actions_and_logs::RowActions, helpers::local_scope};
use crate::domains::make_pill_button;
use gtk4::{glib, prelude::*};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    LiveContainerInfo,
    flatpak_containers::{
        ContainerTarget, LocalRuntime,
        container_cpu::{Choice, Issue, Limit, Quota, Reading, Review},
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn button(
    row: &LiveContainerInfo,
    target: &ContainerTarget,
    context: &Rc<RowActions>,
) -> gtk4::Button {
    let loc = context.loc;
    let button = make_pill_button(tr(loc, "调度", "CPU"), false);
    button.set_sensitive(context.active());
    button.set_tooltip_text(Some(tr(
        loc,
        "查看或限制本次运行的处理器用量",
        "Review or limit CPU use for this run",
    )));
    let label = format!(
        "{} · {}",
        local_scope(target.scope(), loc),
        super::container_row::format_container_name(&row.name)
    );
    let panel = Rc::new(Panel {
        ctx: context.clone(),
        target: target.clone(),
        label,
        id: row.id.clone(),
        button: button.downgrade(),
        prompt: RefCell::new(None),
        busy: Cell::new(false),
        epoch: Cell::new(0),
        active: RefCell::new(None),
    });
    let owner = Rc::downgrade(&panel);
    button.connect_unmap(move |_| {
        if let Some(owner) = owner.upgrade() {
            owner.expire();
        }
    });
    button.connect_clicked(move |_| panel.start(None));
    button
}

struct Panel {
    ctx: Rc<RowActions>,
    target: ContainerTarget,
    label: String,
    id: String,
    button: glib::WeakRef<gtk4::Button>,
    prompt: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
    active: RefCell<Option<Arc<AtomicBool>>>,
    busy: Cell<bool>,
    epoch: Cell<u64>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(active) = self.active.get_mut().take() {
            active.store(false, Ordering::Release);
        }
    }
}

fn line(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(48)
        .build();
    label.add_css_class("nd-user-content");
    label
}

fn dialog(loc: UiLocale, heading: &str, area: &gtk4::Box) -> libadwaita::AlertDialog {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(copy::lifetime(loc))
        .build();
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_width(285)
        .max_content_height(310)
        .propagate_natural_height(true)
        .child(area)
        .build();
    dialog.set_extra_child(Some(&scroll));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

impl Panel {
    fn expire(&self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        if let Some(active) = self.active.take() {
            active.store(false, Ordering::Release);
        }
        let prompt = self.prompt.take().and_then(|w| w.upgrade());
        if let Some(d) = prompt {
            d.force_close();
        }
    }

    fn window(&self) -> Option<gtk4::Window> {
        if !self.ctx.active() {
            return None;
        }
        let button = self.button.upgrade().filter(|b| b.is_mapped())?;
        button.root()?.downcast().ok()
    }

    fn sensitive(&self, enable: bool) {
        if let Some(list) = self.ctx.list.upgrade() {
            list.set_sensitive(enable);
        }
        if let Some(query) = self.ctx.refresh_btn.upgrade() {
            query.set_sensitive(enable);
        }
    }

    fn start(self: &Rc<Self>, change: Option<(Review, Choice)>) {
        if self.busy.get() || self.window().is_none() || self.prompt.borrow().is_some() {
            return;
        }
        let loc = self.ctx.loc;
        let generation = self.ctx.coord.generation();
        let active = Arc::new(AtomicBool::new(true));
        self.active.replace(Some(active.clone()));
        self.busy.set(true);
        self.sensitive(false);
        let target = self.target.clone();
        let progress = self.ctx.coord.progress_notice(if change.is_some() {
            tr(
                loc,
                "正在复核容器和处理器限制…",
                "Verifying the container and its CPU limits…",
            )
        } else {
            tr(
                loc,
                "正在读取当前运行组…",
                "Reading the current runtime group…",
            )
        });
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        let weak = Rc::downgrade(self);
        let work = active.clone();
        self.ctx.runtime.spawn_on_main(
            async move {
                let result = if let Some((review, choice)) = change {
                    let undo = choice == Choice::Undo;
                    Some(review.apply(choice, work.clone()).await.map(|()| undo))
                } else {
                    None
                };
                // Read just this instance. Never invoke the inventory callback
                // here, since connecting to Docker can start other workloads.
                let fresh = if work.load(Ordering::Acquire) && !matches!(result, Some(Err(_))) {
                    Some(Review::inspect(&target).await)
                } else {
                    None
                };
                (result, fresh)
            },
            move |(result, fresh)| {
                drop(progress);
                let _hold = hold;
                let Some(owner) = weak.upgrade() else { return };
                owner.busy.set(false);
                if !owner.ctx.active() {
                    return;
                }
                owner.sensitive(true);
                if !active.load(Ordering::Acquire)
                    || owner.ctx.coord.generation() != generation
                    || owner.window().is_none()
                {
                    return;
                }
                let feedback = owner.ctx.coord.feedback();
                if !feedback.current() {
                    return;
                }
                if let Some(outcome) = result {
                    feedback.toast(match outcome {
                        Ok(true) => tr(loc, "已核实撤销结果。", "Undo verified."),
                        Ok(false) => tr(
                            loc,
                            "已核实本次运行的处理器限制。",
                            "CPU limit verified for this run.",
                        ),
                        Err(e) => copy::problem(loc, e),
                    });
                }
                match fresh {
                    Some(Ok(review)) => owner.show(review),
                    Some(Err(e)) => feedback.toast(copy::problem(loc, e)),
                    None => (),
                }
            },
        );
    }

    fn ask(
        self: &Rc<Self>,
        prompt: libadwaita::AlertDialog,
        then: impl FnOnce(&Rc<Self>, &str) + 'static,
    ) {
        let Some(window) = self.window() else { return };
        let generation = self.ctx.coord.generation();
        let epoch = self.epoch.get().wrapping_add(1);
        self.epoch.set(epoch);
        self.prompt.replace(Some(prompt.downgrade()));
        let weak = Rc::downgrade(self);
        prompt.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |r| {
            let Some(owner) = weak.upgrade() else { return };
            if owner.epoch.get() != epoch
                || owner.prompt.take().is_none()
                || r == "cancel"
                || owner.window().is_none()
                || owner.ctx.coord.generation() != generation
            {
                return;
            }
            then(&owner, &r);
        });
    }

    fn show(self: &Rc<Self>, review: Review) {
        let loc = self.ctx.loc;
        let area = gtk4::Box::new(gtk4::Orientation::Vertical, 9);
        area.append(&line(&self.label));
        let state = review.state();
        area.append(&line(&copy::description(loc, state)));
        let details = gtk4::Expander::builder()
            .label(tr(
                loc,
                "查看容器标识和上级限制",
                "Container identity and parent limits",
            ))
            .child(&line(&copy::details(loc, &review, &self.id)))
            .build();
        area.append(&details);
        let prompt = dialog(
            loc,
            tr(loc, "本次运行的处理器限制", "CPU limits for this run"),
            &area,
        );
        if state.protected_inheritance() {
            area.append(&line(tr(
                loc,
                "无法保证恢复上级核心设置，已保留继承。",
                "Restoring inherited core IDs is uncertain here. Inheritance is preserved.",
            )));
        }
        if let Some(reason) = review.readonly() {
            area.append(&line(copy::problem(loc, reason)));
        } else if state.custom_affinity() {
            area.append(&line(tr(
                loc,
                "容器内部已指定核心，保留现有绑定。",
                "The container has its own CPU affinity. Existing bindings are preserved.",
            )));
        }
        if review.previous().is_some() {
            prompt.add_response("undo", tr(loc, "撤销上次更改", "Undo last change"));
        } else if review.has_record() {
            area.append(&line(tr(
                loc,
                "当前任务限制了撤销，已保留上次记录。",
                "Current tasks prevent undo. The previous record is still available.",
            )));
        }
        let rows = editor::choices(loc, &review);
        let editor = if rows.len() > 1 {
            prompt.add_response("review", tr(loc, "审阅", "Review"));
            let editor = editor::Editor::install(loc, &prompt, rows, state.effective());
            area.append(&editor.area);
            Some(editor)
        } else {
            if review.readonly().is_none() && review.previous().is_none() {
                area.append(&line(tr(
                    loc,
                    "当前没有可安全收紧的选项。",
                    "No lower limit can be applied safely.",
                )));
            }
            None
        };
        self.ask(prompt, move |owner, response| {
            let choice = match response {
                "undo" => Some(Choice::Undo),
                "review" => editor.and_then(|e| e.selected()),
                _ => None,
            };
            if let Some(choice) = choice {
                owner.confirm(review, choice);
            }
        });
    }

    fn confirm(self: &Rc<Self>, review: Review, choice: Choice) {
        let loc = self.ctx.loc;
        let Some(next) = review.proposed(&choice) else {
            self.ctx
                .coord
                .feedback()
                .toast(copy::problem(loc, Issue::Invalid));
            self.show(review);
            return;
        };
        let state = review.state();
        let Some(old) = state.original(&next) else {
            return;
        };
        let undo = choice == Choice::Undo;
        let area = gtk4::Box::new(gtk4::Orientation::Vertical, 9);
        area.append(&line(&self.label));
        area.append(&line(&copy::before_after(
            loc,
            &old,
            &next,
            state.quota().map_or(0, |q| q.period),
        )));
        area.append(&line(&copy::details(loc, &review, &self.id)));
        if !undo && review.has_record() {
            area.append(&line(tr(
                loc,
                "将替换此容器的上一次撤销记录。",
                "This replaces the previous undo record for this container.",
            )));
        }
        let heading = if undo {
            tr(
                loc,
                "恢复此容器的上次限制？",
                "Restore this container’s previous limit?",
            )
        } else {
            tr(loc, "只限制此容器？", "Limit this container only?")
        };
        let prompt = dialog(loc, heading, &area);
        let label = match (self.target.scope() == LocalRuntime::DockerSystem, undo) {
            (true, true) => tr(loc, "授权撤销", "Authorize undo"),
            (true, false) => tr(loc, "授权更改", "Authorize change"),
            (false, true) => tr(loc, "撤销", "Undo"),
            (false, false) => tr(loc, "应用", "Apply"),
        };
        prompt.add_response("apply", label);
        prompt.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
        self.ask(prompt, move |owner, response| {
            if response == "apply" {
                owner.start(Some((review, choice)));
            }
        });
    }
}
