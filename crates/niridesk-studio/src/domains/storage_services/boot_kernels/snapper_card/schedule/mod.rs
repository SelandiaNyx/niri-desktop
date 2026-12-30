//! Explicit shared timeline review inside storage-snapper. The same gate as
//! snapshot creation and per-volume edits serializes authorization. This panel
//! never starts a timer, invokes daemon-reload or synthesizes a saved clock
//! from retention buckets or a missing, stale or stopped live timer.

mod form;
#[cfg(test)]
mod tests;

use super::{View, caption, clear_box_children, policy::text};
use crate::domains::{build_disclosure, make_pill_button};
use gtk4::glib::WeakRef;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    os_convergence::snapper_policy::{Timers, inspect_timers},
    system_ops::config_manager::{
        ConfigFilesManager,
        snapper_time::{Plan, Problem, Review, Schedule, Selection, Weekday},
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) struct Layout {
    pub widget: gtk4::Box,
    pub read: gtk4::Button,
    slot: gtk4::Box,
    status: gtk4::Label,
}

pub(super) fn layout(loc: UiLocale) -> Layout {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&caption(tr(loc,
        "所有开启自动快照的子卷共用这个时间。各卷按小时、天或周保留多少份，只影响清理。",
        "All subvolumes with automatic snapshots share this time. Each volume’s hourly, daily and weekly counts only affect cleanup.")));
    let read = make_pill_button(tr(loc, "读取时间", "Load schedule"), false);
    read.set_halign(gtk4::Align::Start);
    body.append(&read);
    let status = caption("");
    status.set_visible(false);
    body.append(&status);
    let slot = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.append(&slot);
    let widget = build_disclosure(
        tr(loc, "系统快照时间", "System snapshot schedule"),
        Some(tr(loc, "共享", "Shared")),
        false,
        &body,
    );
    Layout {
        widget,
        read,
        slot,
        status,
    }
}

pub(super) struct Panel {
    widget: WeakRef<gtk4::Box>,
    slot: WeakRef<gtk4::Box>,
    status: WeakRef<gtk4::Label>,
    epoch: Cell<u64>,
}

impl Panel {
    pub fn new(ui: &Layout) -> Self {
        Self {
            widget: ui.widget.downgrade(),
            slot: ui.slot.downgrade(),
            status: ui.status.downgrade(),
            epoch: Cell::new(0),
        }
    }
    pub fn busy(&self, busy: bool) {
        if let Some(widget) = self.widget.upgrade() {
            widget.set_sensitive(!busy);
        }
    }
    fn message(&self, text: &str, error: bool) {
        if let Some(status) = self.status.upgrade() {
            status.set_visible(!text.is_empty());
            status.set_text(text);
            if error {
                status.add_css_class("error");
            } else {
                status.remove_css_class("error");
            }
        }
    }
}

fn activation(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "下次系统重新载入服务配置或重启后生效。不会启停定时器或更改清理时间。停用时不执行。",
        "Takes effect on the next system service configuration reload or reboot. Timers are not started or stopped. Cleanup times stay unchanged. An inactive timer will not run.",
    )
}

fn issue(loc: UiLocale, problem: Problem) -> &'static str {
    match problem {
        Problem::MissingHelper => tr(
            loc,
            "缺少可信的管理员助手，只能预览时间。仍可单独管理子卷策略。",
            "A trusted administrator helper is unavailable. You can preview times here and manage volume policies separately.",
        ),
        Problem::Conflict => tr(
            loc,
            "无法安全核实系统计划，可能有自定义配置或权限限制。仅供预览，不覆盖已有设置。",
            "System scheduling could not be verified. Custom settings or permissions may prevent editing. Preview only, existing settings are protected.",
        ),
        Problem::Unavailable => tr(
            loc,
            "未找到可用的系统快照定时器。仅供预览。",
            "A supported system snapshot timer was not found. Preview only.",
        ),
        Problem::Invalid => tr(loc, "请选择完整时间。", "Choose a complete time."),
        Problem::NoChange => tr(loc, "没有可用的更改。", "No change is available."),
        Problem::Changed => tr(
            loc,
            "系统计划或撤销记录已变化，或确认已过期。请重新读取时间。",
            "The schedule or undo record changed, or the review expired. Reload the schedule.",
        ),
        Problem::Cancelled => tr(
            loc,
            "已取消授权。请重新读取时间再试。",
            "Authorization cancelled. Reload the schedule to retry.",
        ),
        Problem::Denied => tr(
            loc,
            "未获授权或助手不可用。请重新读取时间再试。",
            "Authorization failed or the helper was unavailable. Reload the schedule to retry.",
        ),
        Problem::Unconfirmed => tr(
            loc,
            "无法核实更改是否已保存。请重新读取时间，避免重复操作。",
            "The saved schedule could not be verified. Reload before trying again.",
        ),
    }
}

impl View {
    pub(super) fn load_clock(self: &Rc<Self>, anchor: &gtk4::Button) {
        if anchor.is_mapped()
            && anchor.is_sensitive()
            && let Some(id) = self.gate.start()
        {
            self.clock_action(id, None);
        }
    }

    fn clock_action(self: &Rc<Self>, id: u64, plan: Option<Plan>) {
        self.busy(true);
        self.clock.epoch.set(self.clock.epoch.get().wrapping_add(1));
        if let Some(slot) = self.clock.slot.upgrade() {
            clear_box_children(&slot);
        }
        let undo = plan.as_ref().map(Plan::is_undo);
        let loc = self.loc;
        self.clock.message(
            if plan.is_some() {
                tr(
                    loc,
                    "正在授权并核实保存的时间…",
                    "Authorizing and checking the saved schedule…",
                )
            } else {
                tr(
                    loc,
                    "正在读取保存的时间和当前计划…",
                    "Loading the saved and active schedules…",
                )
            },
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                let files = ConfigFilesManager::from_default_paths();
                let review = match plan {
                    Some(plan) => files.apply_snapper_time(plan).await,
                    None => files.review_snapper_time(),
                };
                // A missing bus has no bearing on ownership of the file. Always
                // report current state separately, including after an undo.
                (review, inspect_timers().await)
            },
            move |(result, timers)| {
                let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) else {
                    return;
                };
                view.busy(false);
                view.show_clock(result, timers, undo);
            },
        );
    }

    fn show_clock(
        self: &Rc<Self>,
        result: Result<Review, Problem>,
        timers: Timers,
        undo: Option<bool>,
    ) {
        let Some(slot) = self.clock.slot.upgrade() else {
            return;
        };
        let loc = self.loc;
        let writable =
            !self.runtime.read_only_mode && result.as_ref().is_ok_and(Review::has_helper);
        let saved = result.as_ref().ok().map(Review::saved);
        if let Some(value) = saved {
            slot.append(&caption(&format!(
                "{} · {}",
                tr(loc, "已保存", "Saved"),
                text::clock(loc, value)
            )));
        }
        slot.append(&caption(&text::schedule(loc, &timers)));
        if let Err(error) = &result {
            self.clock
                .message(issue(loc, *error), *error != Problem::Cancelled);
        } else if let Some(restored) = undo {
            let msg = if restored {
                tr(
                    loc,
                    "已恢复并核实上次保存的时间。",
                    "Previous saved schedule restored and verified.",
                )
            } else {
                tr(
                    loc,
                    "快照时间已保存并核实。",
                    "Snapshot schedule saved and verified.",
                )
            };
            self.clock.message(msg, false);
            self.coord.toast(msg);
        } else {
            self.clock.message("", false);
        }
        if result.is_ok() && !writable {
            slot.append(&caption(if self.runtime.read_only_mode {
                tr(
                    loc,
                    "只读模式，可以预览时间。",
                    "Read-only mode. You can preview a time.",
                )
            } else {
                issue(loc, Problem::MissingHelper)
            }));
        }
        slot.append(&caption(activation(loc)));
        let form = form::build(
            loc,
            saved,
            writable,
            result.as_ref().is_ok_and(Review::can_undo),
        );
        let review = Rc::new(result.ok());
        for (button, undo) in [(&form.save, false), (&form.undo, true)] {
            let weak = Rc::downgrade(self);
            let epoch = self.clock.epoch.get();
            let fields = Rc::clone(&form.fields);
            let review = Rc::clone(&review);
            button.connect_clicked(move |anchor| {
                let Some(view) = weak.upgrade() else { return };
                let Some(doc) = review.as_ref() else { return };
                if !writable
                    || view.runtime.read_only_mode
                    || epoch != view.clock.epoch.get()
                    || !anchor.is_mapped()
                    || !anchor.is_sensitive()
                {
                    return;
                }
                let selection = if undo {
                    Ok(Selection::Undo)
                } else {
                    fields.value().map(Selection::Set)
                };
                match selection.and_then(|s| doc.preview(s)) {
                    Ok(plan) => view.confirm_clock(anchor, plan),
                    Err(error) => view
                        .clock
                        .message(issue(loc, error), error != Problem::NoChange),
                }
            });
        }
        slot.append(&form.widget);
    }

    fn confirm_clock(self: &Rc<Self>, anchor: &gtk4::Button, plan: Plan) {
        let Some(id) = self.gate.start() else { return };
        self.busy(true);
        let dialog = confirmation(self.loc, plan.before(), plan.after(), plan.is_undo());
        let weak = Rc::downgrade(self);
        let once = RefCell::new(Some(plan));
        let generation = self.coord.generation();
        let epoch = self.clock.epoch.get();
        let button = anchor.downgrade();
        dialog.connect_response(None, move |_, response| {
            let Some(view) = weak.upgrade().filter(|v| v.gate.current(id)) else {
                return;
            };
            let Some(plan) = once.take() else { return };
            if response == "confirm"
                && generation == view.coord.generation()
                && epoch == view.clock.epoch.get()
                && !view.runtime.read_only_mode
                && button.upgrade().is_some_and(|b| b.is_mapped())
            {
                view.clock_action(id, Some(plan));
            } else if view.gate.finish(id) {
                view.busy(false);
            }
        });
        dialog.present(Some(anchor));
    }
}

fn confirmation(
    loc: UiLocale,
    before: Schedule,
    after: Schedule,
    undo: bool,
) -> libadwaita::AlertDialog {
    let summary = caption(&format!(
        "{} → {}\n{}",
        text::clock(loc, before),
        text::clock(loc, after),
        form::expression(after)
    ));
    summary.add_css_class("nd-user-content");
    summary.set_max_width_chars(36);
    let message = format!(
        "{}\n{}",
        tr(
            loc,
            "影响所有开启自动快照的子卷，使用本机时间。提高频率可能增加磁盘占用。各卷保留数量不变。",
            "This changes local times for every volume using automatic snapshots. More frequent snapshots may use more space. Retention counts stay unchanged."
        ),
        activation(loc)
    );
    let dialog = libadwaita::AlertDialog::builder()
        .heading(if undo {
            tr(
                loc,
                "恢复系统快照时间？",
                "Restore system snapshot schedule?",
            )
        } else {
            tr(
                loc,
                "更改系统快照时间？",
                "Change system snapshot schedule?",
            )
        })
        .body(&message)
        .extra_child(&summary)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "confirm",
        if undo {
            tr(loc, "授权恢复", "Authorize restore")
        } else {
            tr(loc, "授权保存", "Authorize save")
        },
    );
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog
}
