//! Explicit session buffer editing. The last verified value stays selected
//! until a readback succeeds. Unknown or custom values never select Auto.
//! No audio subprocess runs during page construction or volume adjustment.
//! The controller keeps the receipt if this page is rebuilt during a write.

use gtk4::{glib::WeakRef, prelude::*};
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::audio::quantum::{ClockDocument, ClockIssue, ClockReview, PRESETS};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::super::build_icon_pill;
use super::formatters::{
    format_quantum_caption, format_quantum_choice_label, format_quantum_short_label,
};
use crate::domains::{
    DomainCoordinator, WeakSegmentedControl, build_list_row, build_segmented, make_pill_button,
};
use crate::runtime::StudioRuntime;

struct Controls {
    reload: WeakRef<gtk4::Button>,
    undo: WeakRef<gtk4::Button>,
    label: WeakRef<gtk4::Label>,
    choices: WeakSegmentedControl<Option<u32>>,
    loc: UiLocale,
}

struct View {
    ui: Controls,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    current: RefCell<Option<ClockDocument>>,
    pending: Cell<bool>,
    generation: Cell<u64>,
}

pub(super) fn attach(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    actions: &gtk4::Box,
    list: &gtk4::Box,
) {
    let view = Rc::new_cyclic(|weak: &std::rc::Weak<View>| {
        let weak = weak.clone();
        let ui = Controls::new(loc, actions, list, move |target| {
            if let Some(v) = weak.upgrade() {
                v.review(Some(target));
            }
        });
        View {
            ui,
            runtime: rt.clone(),
            coord: coord.clone(),
            current: RefCell::new(None),
            pending: Cell::new(false),
            generation: Cell::new(0),
        }
    });
    if let Some(btn) = view.ui.reload.upgrade() {
        let v = Rc::clone(&view);
        btn.connect_clicked(move |_| v.run(None));
    }
    if let Some(btn) = view.ui.undo.upgrade() {
        let v = Rc::clone(&view);
        btn.connect_clicked(move |_| v.review(None));
    }
    view.render(None);
}

#[derive(Clone, Copy)]
struct Summary {
    rate: u32,
    configured: u32,
    forced: Option<u32>,
    bounds: (u32, u32),
    undo: bool,
}

impl From<&ClockDocument> for Summary {
    fn from(d: &ClockDocument) -> Self {
        Self {
            rate: d.rate(),
            configured: d.configured(),
            forced: d.forced(),
            bounds: d.bounds(),
            undo: d.can_undo(),
        }
    }
}

impl Controls {
    fn new(
        loc: UiLocale,
        actions: &gtk4::Box,
        list: &gtk4::Box,
        select: impl Fn(Option<u32>) + 'static,
    ) -> Self {
        let reload = make_pill_button(tr(loc, "读取缓冲", "Read buffer"), false);
        let undo = build_icon_pill(
            "edit-undo-symbolic",
            "edit-undo-symbolic",
            tr(
                loc,
                "查看并撤销上次缓冲调整",
                "Review and undo the last buffer change",
            ),
        );
        actions.append(&undo);
        actions.append(&reload);
        let row = build_list_row(
            None,
            tr(loc, "本次会话的音频缓冲", "Session buffer"),
            Some(""),
            false,
        );
        let opts = PRESETS.map(|value| (value, format_quantum_short_label(value, loc), None));
        let choices = build_segmented(&opts, None, select);
        choices.container.add_css_class("nd-tabular");
        row.trailing.append(&choices.container);
        list.append(&row.root);
        Self {
            reload: reload.downgrade(),
            undo: undo.downgrade(),
            label: row
                .subtitle
                .as_ref()
                .map(|v| v.downgrade())
                .unwrap_or_default(),
            choices: choices.downgrade(),
            loc,
        }
    }

    fn render(&self, data: Option<Summary>, busy: bool, read_only: bool, message: Option<&str>) {
        let loc = self.loc;
        if let Some(reload) = self.reload.upgrade() {
            reload.set_sensitive(!busy);
            reload.set_label(if data.is_none() {
                tr(loc, "读取缓冲", "Read buffer")
            } else {
                tr(loc, "刷新缓冲", "Refresh buffer")
            });
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_visible(!read_only && data.is_some_and(|d| d.undo));
            undo.set_sensitive(!busy && !read_only && data.is_some_and(|d| d.undo));
        }
        if let Some(d) = data
            && PRESETS.contains(&d.forced)
        {
            self.choices.set_active(d.forced);
        } else {
            self.choices.clear_active();
        }
        for choice in PRESETS {
            let supported =
                data.is_some_and(|d| choice.is_none_or(|n| (d.bounds.0..=d.bounds.1).contains(&n)));
            self.choices
                .set_option_sensitive(choice, supported && !busy && !read_only);
            let hint = data.map(|d| {
                if supported {
                    format_quantum_choice_label(choice, d.rate, loc)
                } else {
                    tr(
                        loc,
                        "超出当前服务的缓冲范围",
                        "Outside the server's buffer range",
                    )
                    .to_owned()
                }
            });
            self.choices.set_option_tooltip(choice, hint.as_deref());
        }
        let Some(label) = self.label.upgrade() else {
            return;
        };
        let text = match (message, data) {
            (Some(msg), _) => msg.to_owned(),
            (_, Some(d)) => format_quantum_caption(d.forced.unwrap_or(d.configured), d.rate, loc),
            _ => tr(
                loc,
                "读取后可查看缓冲范围和当前设置。",
                "Read the buffer to check the range and current setting.",
            )
            .to_owned(),
        };
        label.set_visible(true);
        label.set_text(&text);
        label.set_tooltip_text(Some(&match data {
            Some(d) => {
                let mode = if d.forced.is_some() {
                    tr(loc, "固定", "Fixed")
                } else {
                    tr(loc, "自动", "Auto")
                };
                let (low, high) = d.bounds;
                match loc {
                    UiLocale::ZhCn => format!("{mode} · {text}\n支持 {low} 至 {high} 帧"),
                    UiLocale::EnUs => format!("{mode} · {text}\nSupports {low} to {high} frames"),
                }
            }
            None => text,
        }));
    }
}

impl View {
    fn render(&self, msg: Option<&str>) {
        let summary = self.current.borrow().as_ref().map(Summary::from);
        self.ui.render(
            summary,
            self.pending.get(),
            self.runtime.read_only_mode,
            msg,
        );
    }

    fn run(self: &Rc<Self>, review: Option<ClockReview>) {
        let writing = review.is_some();
        if (writing && self.runtime.read_only_mode) || self.pending.replace(true) {
            return;
        }
        let ticket = self.generation.get().saturating_add(1);
        self.generation.set(ticket);
        let loc = self.ui.loc;
        self.render(Some(if writing {
            tr(
                loc,
                "正在核对并调整缓冲…",
                "Checking and applying the buffer…",
            )
        } else {
            tr(loc, "正在读取…", "Reading…")
        }));
        let view = Rc::clone(self);
        let session = self.runtime.audio.clock.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                match review {
                    Some(plan) => session.apply(plan).await,
                    None => session.read().await,
                }
            },
            move |result| {
                if view.generation.get() != ticket || view.ui.reload.upgrade().is_none() {
                    return;
                }
                view.pending.set(false);
                let problem = result.as_ref().err().map(|e| message(*e, loc));
                view.current.replace(result.ok());
                view.render(problem);
                if writing {
                    view.coord.toast(problem.unwrap_or_else(|| {
                        tr(loc, "已核实新的缓冲设置。", "Buffer setting verified.")
                    }));
                }
            },
        );
    }

    fn review(self: &Rc<Self>, choice: Option<Option<u32>>) {
        // Restore the radio state immediately, including on Escape.
        self.render(None);
        if self.pending.get() || self.runtime.read_only_mode {
            return;
        }
        let request = {
            let slot = self.current.borrow();
            let Some(document) = slot.as_ref() else {
                return;
            };
            match choice {
                Some(target) => document.review(target),
                None => document.undo(),
            }
        };
        let review = match request {
            Ok(plan) => plan,
            Err(ClockIssue::Unchanged) => return,
            Err(e) => return self.coord.toast(message(e, self.ui.loc)),
        };
        let Some(anchor) = self.ui.reload.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        let Some(root) = anchor
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let dialog = confirmation(
            self.ui.loc,
            review.previous(),
            review.target(),
            review.undo(),
        );
        self.pending.set(true);
        self.render(None);
        let generation = self.coord.generation();
        let view = Rc::clone(self);
        dialog.choose(Some(&root), gtk4::gio::Cancellable::NONE, move |answer| {
            view.pending.set(false);
            if view.coord.generation() != generation {
                return;
            }
            if answer == "apply" && view.ui.reload.upgrade().is_some_and(|b| b.is_mapped()) {
                view.run(Some(review));
            } else {
                view.render(None);
            }
        });
    }
}

fn message(error: ClockIssue, loc: UiLocale) -> &'static str {
    use ClockIssue::*;
    match error {
        Unavailable => tr(
            loc,
            "本地音频服务或读取工具不可用。",
            "The local audio service or its clock tool is unavailable.",
        ),
        Invalid => tr(
            loc,
            "无法核实当前时钟，已停用调整。",
            "The current clock could not be verified. Changes are disabled.",
        ),
        Unsupported => tr(
            loc,
            "超出当前缓冲范围。",
            "Outside the current buffer range.",
        ),
        Busy => tr(
            loc,
            "正在处理另一项调整，请稍后刷新。",
            "Another change is in progress. Refresh shortly.",
        ),
        Changed => tr(
            loc,
            "服务或设置已改变，请重新读取。",
            "The service or its settings changed. Read the buffer again.",
        ),
        Unchanged => tr(loc, "设置没有变化。", "No change."),
        Unconfirmed => tr(
            loc,
            "未能确认结果。请重新读取后再决定。",
            "The result is unclear. Read the buffer again before retrying.",
        ),
    }
}

fn confirmation(
    loc: UiLocale,
    before: Option<u32>,
    after: Option<u32>,
    undo: bool,
) -> libadwaita::AlertDialog {
    let label = |n: Option<u32>| match (loc, n) {
        (_, None) => tr(loc, "自动", "Auto").to_owned(),
        (UiLocale::ZhCn, Some(n)) => format!("{n} 帧"),
        (UiLocale::EnUs, Some(n)) => format!("{n} frames"),
    };
    let effect = if undo {
        tr(
            loc,
            "还原会立即影响所有应用。这会用掉本次撤销记录。",
            "Restoring affects all apps immediately and uses this undo record.",
        )
    } else {
        tr(
            loc,
            "立即影响所有应用。缓冲过小可能导致爆音，过大可能增加延迟。可在此窗口撤销，服务或设置变化后需重新核对。",
            "Affects all apps now. Smaller buffers can cause crackling and larger ones add delay. Undo is available in this window while the service and settings match.",
        )
    };
    let body = format!("{} → {}\n\n{effect}", label(before), label(after));
    let title = if undo {
        tr(loc, "还原上次的音频缓冲？", "Restore the previous buffer?")
    } else {
        tr(
            loc,
            "调整本次会话的音频缓冲？",
            "Change the session buffer?",
        )
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(&body)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "apply",
        if undo {
            tr(loc, "撤销", "Undo")
        } else {
            tr(loc, "应用", "Apply")
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

#[cfg(test)]
mod tests;
