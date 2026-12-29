//! On-demand battery limit review for the existing power card. A worker
//! reads individual system batteries only after a click. The old boot
//! rule stays visible independently, even when live inspection fails.

mod copy;
#[cfg(test)]
mod tests;

use crate::{
    domains::{
        DomainCoordinator, build_list, build_list_row, clear_box_children, make_pill_button,
    },
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::hardware_control::charge::{
    self, Action, Battery, Issue, Legacy, PRESETS, Report, Selection,
};
use std::{cell::Cell, rc::Rc};

pub(super) fn build(rt: &StudioRuntime, coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    assemble(rt, coord, loc).0
}

// Do not offer two identical targets if the journal already restores
// one of the presets. Only Undo consumes the saved receipt.
fn choices(propose: impl Fn(Selection) -> Option<u8>) -> Vec<(Selection, u8)> {
    let undo = propose(Selection::Undo);
    let mut choices = PRESETS
        .map(Selection::Preset)
        .into_iter()
        .filter_map(|choice| {
            let n = propose(choice)?;
            (Some(n) != undo).then_some((choice, n))
        })
        .collect::<Vec<_>>();
    if let Some(n) = undo {
        choices.push((Selection::Undo, n));
    }
    choices
}

fn caption() -> gtk4::Label {
    let label = gtk4::Label::new(None);
    label.add_css_class("nd-caption");
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<Panel>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let header = build_list();
    let row = build_list_row(
        Some("battery-symbolic"),
        tr(loc, "电池充电上限", "Battery charge limit"),
        Some(tr(
            loc,
            "按需读取电池控制器。不会自动写入开机规则。",
            "Read the battery controller on request. No automatic boot rules.",
        )),
        false,
    );
    let check = make_pill_button(tr(loc, "检查电池", "Check battery"), false);
    row.trailing.append(&check);
    header.append(&row.root);
    root.append(&header);
    let status = caption();
    let legacy = caption();
    legacy.add_css_class("nd-user-content");
    let rows = build_list();
    root.append(&status);
    root.append(&legacy);
    root.append(&rows);
    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        check: check.downgrade(),
        status,
        legacy,
        rows,
        generation: Cell::new(0),
        prompt: Cell::new(0),
        busy: Cell::new(false),
    });
    panel.clear();
    // Only the button keeps a strong owner. Row closures and asynchronous
    // completions outlive the current review without retaining widgets.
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
    check: glib::WeakRef<gtk4::Button>,
    status: gtk4::Label,
    legacy: gtk4::Label,
    rows: gtk4::Box,
    generation: Cell<u64>,
    prompt: Cell<u64>,
    busy: Cell<bool>,
}

impl Panel {
    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        for label in [&self.status, &self.legacy] {
            label.set_text("");
            label.set_visible(false);
        }
        clear_box_children(&self.rows);
        self.rows.set_visible(false);
    }

    fn tell(&self, message: &str) {
        self.status.set_text(message);
        self.status.set_visible(!message.is_empty());
    }

    fn show(
        self: &Rc<Self>,
        outcome: Option<Result<Selection, Issue>>,
        report: Result<Report, Issue>,
    ) {
        self.clear();
        let loc = self.loc;
        let mut notes = Vec::new();
        if let Some(outcome) = outcome {
            notes.push(match outcome {
                Ok(Selection::Undo) => tr(
                    loc,
                    "已撤销并核实当时的上限。",
                    "Undo verified immediately after the change.",
                ),
                Ok(Selection::Preset(_)) => tr(
                    loc,
                    "已更改并核实当时的上限。",
                    "Limit verified immediately after applying it.",
                ),
                Err(issue) => copy::problem(loc, issue),
            });
        }
        let mut has_legacy = false;
        let devices = report.and_then(|report| {
            if let Some(warning) = copy::legacy(loc, &report.legacy) {
                self.legacy.set_text(&warning);
                self.legacy.set_visible(true);
                has_legacy = true;
            }
            report.devices
        });
        match devices {
            Err(issue) => notes.push(copy::problem(loc, issue)),
            Ok(devices) => {
                if devices.partial {
                    notes.push(tr(
                        loc,
                        "部分供电记录无法核实，只能查看。",
                        "Some power records could not be verified. View only.",
                    ));
                } else if devices.items.is_empty() {
                    notes.push(tr(
                        loc,
                        "未发现可识别的系统电池。",
                        "No identifiable system battery found.",
                    ));
                } else {
                    notes.push(tr(loc,"显示上次检查结果。固件可能保留限值，其他电源管理工具也可能覆盖它。","Showing the last check. Firmware may retain limits and other power tools may override them."));
                }
                let read_only =
                    self.rt.read_only_mode || devices.partial || devices.items.len() != 1;
                for battery in devices.items {
                    self.row(battery, read_only, has_legacy);
                }
            }
        }
        self.tell(&notes.join(" "));
        self.rows.set_visible(self.rows.first_child().is_some());
    }

    fn row(self: &Rc<Self>, battery: Battery, readonly: bool, legacy: bool) {
        let loc = self.loc;
        let row = build_list_row(
            None,
            &copy::title(loc, &battery),
            Some(&copy::detail(loc, &battery, readonly)),
            false,
        );
        row.title.add_css_class("nd-user-content");
        self.rows.append(&row.root);
        if readonly {
            return;
        }
        let Ok(action) = battery.action else { return };
        let generation = self.generation.get();
        let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        for (selection, target) in choices(|choice| action.proposed(choice)) {
            let label = match selection {
                Selection::Undo => format!("{} {target}%", tr(loc, "恢复到", "Restore")),
                Selection::Preset(_) => format!("{target}%"),
            };
            let button = make_pill_button(&label, false);
            let body = copy::confirm(loc, &battery.name, action.current(), target, legacy);
            let change = action.clone();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                if let Some(panel) = weak.upgrade().filter(|p| p.generation.get() == generation) {
                    panel.confirm(button, change.clone(), selection, &body);
                }
            });
            buttons.append(&button);
        }
        if buttons.first_child().is_none() {
            let note = caption();
            note.set_text(tr(
                loc,
                "没有满足当前充电起点的其他预设。",
                "No alternative preset exceeds the current start threshold.",
            ));
            self.rows.append(&note);
        } else {
            self.rows.append(&buttons);
        }
    }

    fn confirm(
        self: &Rc<Self>,
        button: &gtk4::Button,
        action: Action,
        selection: Selection,
        body: &str,
    ) {
        if self.rt.read_only_mode || self.busy.get() || !button.is_mapped() {
            return;
        }
        let epoch = self.generation.get();
        let ui = self.coord.generation();
        let id = self.prompt.get().wrapping_add(1);
        self.prompt.set(id);
        let weak = Rc::downgrade(self);
        let cancelled = weak.clone();
        let label = if selection == Selection::Undo {
            tr(self.loc, "撤销上限更改", "Undo charge limit")
        } else {
            tr(self.loc, "调整充电上限", "Change charge limit")
        };
        super::super::confirm_suggested(
            Some(button),
            label,
            body,
            label,
            self.loc,
            move || {
                if let Some(panel) = weak.upgrade().filter(|p| {
                    p.prompt.get() == id
                        && p.generation.get() == epoch
                        && p.coord.generation() == ui
                }) {
                    panel.start(Some((action, selection)));
                }
            },
            move || {
                if let Some(panel) = cancelled.upgrade().filter(|p| p.prompt.get() == id) {
                    panel.prompt.set(id.wrapping_add(1));
                }
            },
        );
    }

    fn start(self: &Rc<Self>, approved: Option<(Action, Selection)>) {
        let Some(button) = self.check.upgrade().filter(|v| v.is_mapped()) else {
            return;
        };
        if self.busy.get() || (approved.is_some() && self.rt.read_only_mode) {
            return;
        }
        self.busy.set(true);
        self.clear();
        button.set_sensitive(false);
        self.tell(if approved.is_some() {
            tr(
                self.loc,
                "正在核对电池并等待授权…",
                "Checking the battery and waiting for authorization…",
            )
        } else {
            tr(self.loc, "正在读取充电设置…", "Reading charge settings…")
        });
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                let outcome = match approved {
                    Some((action, choice)) => Some(action.apply(choice).await.map(|()| choice)),
                    None => None,
                };
                let report = tokio::task::spawn_blocking(charge::inspect)
                    .await
                    .map_err(|_| Issue::Unavailable);
                (outcome, report)
            },
            move |(outcome, report)| {
                let Some(panel) = weak.upgrade() else { return };
                panel.busy.set(false);
                if let Some(check) = panel.check.upgrade() {
                    check.set_sensitive(true);
                    if generation == panel.generation.get() && check.is_mapped() {
                        panel.show(outcome, report);
                    }
                }
            },
        );
    }
}
