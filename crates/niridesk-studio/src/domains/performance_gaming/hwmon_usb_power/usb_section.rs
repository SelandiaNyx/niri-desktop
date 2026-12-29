//! Shared, on-demand USB power and wakeup review. The card's ordinary
//! refresh never scans a bus. A connection, its setting and one proposed
//! inverse are reviewed together. ACPI is a separate passive table.

mod copy;
mod rows;
#[cfg(test)]
mod tests;

use super::super::confirm_destructive_with_cancel;
use crate::{
    domains::{
        DomainCoordinator, build_disclosure, build_list, build_list_row, clear_box_children,
        make_pill_button,
    },
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    hardware_control::usb_autosuspend::{self as usb, Action, Field, Issue, Report},
    os_convergence::{AcpiWakeupReport, inspect_acpi_wakeup},
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
enum Source {
    Usb(Field),
    Acpi,
}

enum Data {
    Usb(Report),
    Acpi(AcpiWakeupReport),
}

impl Source {
    fn inspect(self) -> Result<Data, Issue> {
        match self {
            Self::Usb(field) => usb::inspect(field).map(Data::Usb),
            Self::Acpi => Ok(Data::Acpi(inspect_acpi_wakeup())),
        }
    }
}

pub(super) fn build(rt: &StudioRuntime, coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    let content = assemble(rt, coord, loc, Source::Usb(Field::Control)).0;
    build_disclosure(
        tr(loc, "USB 自动休眠", "USB autosuspend"),
        Some(tr(loc, "当前连接", "Current connection")),
        false,
        &content,
    )
}

pub(in crate::domains::performance_gaming) fn build_wakeup(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.append(&assemble(rt, coord, loc, Source::Usb(Field::Wakeup)).0);
    let table = assemble(rt, coord, loc, Source::Acpi).0;
    content.append(&build_disclosure(
        tr(loc, "ACPI 唤醒源", "ACPI wake sources"),
        Some(tr(loc, "只读", "Read only")),
        false,
        &table,
    ));
    content
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    source: Source,
) -> (gtk4::Box, Rc<Panel>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let list = build_list();
    let (title, explanation, label) = copy::heading(loc, source);
    let row = build_list_row(None, title, Some(explanation), false);
    let check = make_pill_button(label, false);
    row.trailing.append(&check);
    list.append(&row.root);
    root.append(&list);

    let status = gtk4::Label::new(None);
    status.add_css_class("nd-caption");
    status.set_wrap(true);
    status.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    status.set_xalign(0.0);
    root.append(&status);
    let results = build_list();
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(280)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&results)
        .build();
    root.append(&scroll);
    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        source,
        check: check.downgrade(),
        status,
        results,
        scroll,
        busy: Cell::new(false),
        generation: Cell::new(0),
        prompt: Cell::new(0),
    });
    panel.clear();
    // Only the review button owns this controller. The reverse link,
    // all row handlers and completions must be weak across page rebuilds.
    let owner = panel.clone();
    check.connect_clicked(move |_| owner.start(None));
    let weak = Rc::downgrade(&panel);
    root.connect_unmap(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.clear();
        }
    });
    (root, panel)
}

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    source: Source,
    check: glib::WeakRef<gtk4::Button>,
    status: gtk4::Label,
    results: gtk4::Box,
    scroll: gtk4::ScrolledWindow,
    busy: Cell<bool>,
    generation: Cell<u64>,
    prompt: Cell<u64>,
}

impl Panel {
    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.status.set_visible(false);
        self.status.set_text("");
        self.scroll.set_visible(false);
        clear_box_children(&self.results);
    }

    fn tell(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
    }

    fn start(self: &Rc<Self>, approved: Option<(Action, bool)>) {
        let Some(button) = self.check.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        if self.busy.get()
            || (approved.is_some()
                && (self.rt.read_only_mode || matches!(self.source, Source::Acpi)))
        {
            return;
        }
        self.busy.set(true);
        self.clear();
        button.set_sensitive(false);
        let loc = self.loc;
        self.tell(if approved.is_some() {
            tr(
                loc,
                "正在核对连接并等待授权…",
                "Checking the connection and waiting for authorization…",
            )
        } else {
            tr(loc, "正在读取内核记录…", "Reading kernel records…")
        });

        let source = self.source;
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                // The helper and client both check the selected field. A fresh
                // snapshot reports any later driver changes as a separate fact.
                let outcome = match approved {
                    None => None,
                    Some((action, undo)) => Some(action.apply(undo).await.map(|()| undo)),
                };
                let report = tokio::task::spawn_blocking(move || source.inspect())
                    .await
                    .unwrap_or(Err(Issue::Unavailable));
                (outcome, report)
            },
            move |(outcome, result)| {
                let Some(panel) = weak.upgrade() else { return };
                panel.busy.set(false);
                if let Some(check) = panel.check.upgrade() {
                    check.set_sensitive(true);
                    if generation == panel.generation.get() && check.is_mapped() {
                        panel.show(outcome, result);
                    }
                }
            },
        );
    }

    fn show(self: &Rc<Self>, outcome: Option<Result<bool, Issue>>, result: Result<Data, Issue>) {
        self.clear();
        let mut notes = Vec::new();
        if let Some(status) = outcome {
            notes.push(match status {
                Ok(true) => tr(
                    self.loc,
                    "已撤销并核实当时的设置。",
                    "Undo verified immediately after the change.",
                ),
                Ok(false) => tr(
                    self.loc,
                    "已更改并核实当时的设置。",
                    "Change verified immediately after applying it.",
                ),
                Err(issue) => copy::failure(self.loc, issue),
            });
        }
        match result {
            Err(issue) => notes.push(copy::failure(self.loc, issue)),
            Ok(Data::Usb(report)) => self.usb_rows(report, &mut notes),
            Ok(Data::Acpi(report)) => self.acpi_rows(report, &mut notes),
        }
        self.scroll
            .set_visible(self.results.first_child().is_some());
        self.tell(&notes.join(" "));
    }

    fn confirm(
        self: &Rc<Self>,
        button: &gtk4::Button,
        action: Action,
        generation: u64,
        label: &'static str,
        message: &str,
    ) {
        if self.rt.read_only_mode
            || self.busy.get()
            || generation != self.generation.get()
            || !button.is_mapped()
        {
            return;
        }
        let prompt = self.prompt.get().wrapping_add(1);
        self.prompt.set(prompt);
        let ui = self.coord.generation();
        let weak = Rc::downgrade(self);
        let cancel = weak.clone();
        confirm_destructive_with_cancel(
            Some(button),
            label,
            message,
            label,
            self.loc,
            move || {
                if let Some(panel) = weak.upgrade().filter(|p| {
                    p.generation.get() == generation
                        && p.coord.generation() == ui
                        && p.prompt.get() == prompt
                }) {
                    let undo = action.can_undo();
                    panel.start(Some((action, undo)));
                }
            },
            move || {
                if let Some(panel) = cancel.upgrade().filter(|p| p.prompt.get() == prompt) {
                    panel.prompt.set(prompt.wrapping_add(1));
                }
            },
        );
    }
}
