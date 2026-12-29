//! One native Waydroid CPU sheet shared by the software, gaming and container
//! pages. Only an explicit, reviewed action can request Polkit. All system and
//! history access is off the GTK thread. A closed/reopened sheet never receives
//! an obsolete result or owns a cycle through one of its buttons.

mod content;
mod messages;

use crate::{
    domains::{clear_box_children, make_pill_button},
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppEntry, detect_cpu_topology,
    waydroid_cpu::{self, Change, Error, Target},
};
use std::{cell::Cell, rc::Rc};

pub(in crate::domains) fn for_app(app: &DesktopAppEntry) -> Option<Target> {
    waydroid_cpu::desktop_target(&app.desktop_id, &app.exec_argv)
}

pub(in crate::domains) fn button(
    rt: &StudioRuntime,
    loc: UiLocale,
    target: Target,
    compact: bool,
) -> gtk4::Button {
    let title = messages::title(loc, &target);
    let button = make_pill_button(
        if compact {
            tr(loc, "核心", "CPUs")
        } else {
            title
        },
        false,
    );
    button.set_valign(gtk4::Align::Center);
    if rt.read_only_mode {
        button.set_sensitive(false);
        button.set_tooltip_text(Some(tr(loc, "只读预览", "Read-only preview")));
    } else {
        button.set_tooltip_text(Some(title));
        let rt = rt.clone();
        button.connect_clicked(move |anchor| {
            if anchor.is_mapped() && !rt.read_only_mode {
                Sheet::present(anchor, rt.clone(), loc, target.clone());
            }
        });
    }
    button
}

struct Sheet {
    rt: StudioRuntime,
    loc: UiLocale,
    target: Target,
    generation: Cell<u64>,
    busy: Cell<bool>,
    dialog: glib::WeakRef<libadwaita::Dialog>,
    body: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
}

impl Sheet {
    fn present(anchor: &gtk4::Button, rt: StudioRuntime, loc: UiLocale, target: Target) {
        let dialog = libadwaita::Dialog::builder()
            .title(messages::title(loc, &target))
            .content_width(460)
            .build();
        dialog.add_css_class("nd-app-editor");
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        body.add_css_class("nd-cpu-popover-body");
        body.set_margin_start(10);
        body.set_margin_end(10);
        body.set_margin_bottom(10);
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .max_content_height(540)
            .child(&body)
            .build();
        let status = gtk4::Label::builder()
            .accessible_role(gtk4::AccessibleRole::Status)
            .wrap(true)
            .max_width_chars(46)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(8)
            .visible(false)
            .build();
        status.add_css_class("nd-caption");
        let toolbar = libadwaita::ToolbarView::new();
        toolbar.add_css_class("nd-app-sheet");
        toolbar.add_top_bar(&libadwaita::HeaderBar::new());
        toolbar.set_content(Some(&scroller));
        toolbar.add_bottom_bar(&status);
        dialog.set_child(Some(&toolbar));
        let sheet = Rc::new(Self {
            rt,
            loc,
            target,
            generation: Cell::new(0),
            busy: Cell::new(false),
            dialog: dialog.downgrade(),
            body: body.downgrade(),
            status: status.downgrade(),
        });
        let closing = sheet.clone();
        dialog.connect_closed(move |_| {
            closing.advance();
        });
        dialog.present(Some(anchor));
        crate::i18n_helpers::localize_gtk_stock_chrome(dialog.upcast_ref::<gtk4::Widget>(), loc);
        sheet.refresh();
    }

    fn advance(&self) -> u64 {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        generation
    }

    fn report(&self, text: &str) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(text);
            status.set_visible(!text.is_empty());
        }
    }

    fn refresh(self: &Rc<Self>) {
        if self.busy.get() || self.rt.read_only_mode {
            return;
        }
        let Some(body) = self.body.upgrade() else {
            return;
        };
        let generation = self.advance();
        clear_box_children(&body);
        body.append(&content::caption(tr(
            self.loc,
            "正在核对会话与可用核心…",
            "Checking the session and available CPUs…",
        )));
        let sheet = self.clone();
        let target = self.target.clone();
        self.rt.spawn_on_main(
            async move {
                tokio::task::spawn_blocking(move || {
                    waydroid_cpu::inspect(&target).map(|view| (view, detect_cpu_topology()))
                })
                .await
                .unwrap_or(Err(Error::Failed))
            },
            move |result| {
                if generation != sheet.generation.get() {
                    return;
                }
                let Some(body) = sheet.body.upgrade() else {
                    return;
                };
                sheet.render(&body, result);
            },
        );
    }

    fn review(self: &Rc<Self>, plan: Change, undo: bool) {
        if self.busy.get() || self.rt.read_only_mode {
            return;
        }
        let Some(body) = self.body.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        let generation = self.generation.get();
        let loc = self.loc;
        let alert = libadwaita::AlertDialog::builder()
            .heading(if undo {
                tr(
                    loc,
                    "恢复上次的核心设置？",
                    "Restore previous CPU settings?",
                )
            } else {
                tr(loc, "更改当前可用核心？", "Change available CPUs now?")
            })
            .body(messages::review(loc, &plan))
            .build();
        alert.add_css_class("nd-user-content");
        alert.add_response("cancel", tr(loc, "取消", "Cancel"));
        alert.add_response(
            "confirm",
            if undo {
                tr(loc, "授权并恢复", "Authorize and restore")
            } else {
                tr(loc, "授权并应用", "Authorize and apply")
            },
        );
        alert.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
        alert.set_default_response(Some("cancel"));
        alert.set_close_response("cancel");
        let sheet = self.clone();
        alert.choose(Some(&body), gtk4::gio::Cancellable::NONE, move |response| {
            if response == "confirm" && sheet.generation.get() == generation {
                sheet.apply(plan);
            }
        });
    }

    fn apply(self: &Rc<Self>, plan: Change) {
        let (Some(body), Some(dialog)) = (self.body.upgrade(), self.dialog.upgrade()) else {
            return;
        };
        if self.rt.read_only_mode || self.busy.replace(true) {
            return;
        }
        let generation = self.advance();
        body.set_sensitive(false);
        dialog.set_can_close(false);
        self.report(tr(
            self.loc,
            "正在等待授权并核实结果…",
            "Waiting for authorization and verifying the result…",
        ));
        // Keep the transaction alive even if the host window goes away.
        // The worker holds the cross-window journal lock until verification.
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        let sheet = self.clone();
        self.rt
            .spawn_on_main(waydroid_cpu::apply(plan), move |result| {
                let _hold = hold;
                if generation != sheet.generation.get() {
                    return;
                }
                let (Some(body), Some(dialog)) = (sheet.body.upgrade(), sheet.dialog.upgrade())
                else {
                    return;
                };
                sheet.busy.set(false);
                dialog.set_can_close(true);
                body.set_sensitive(true);
                sheet.report(match result {
                    Ok(()) => tr(
                        sheet.loc,
                        "已应用并核实核心设置。",
                        "CPU settings applied and verified.",
                    ),
                    Err(err) => messages::issue(sheet.loc, err),
                });
                sheet.refresh();
            });
    }
}
