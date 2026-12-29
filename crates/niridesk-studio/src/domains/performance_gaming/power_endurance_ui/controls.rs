//! Dynamic profile pills and an explicit before/after confirmation.
//! Known modes get short labels. Every supported new mode keeps its
//! actual name and the apply path still checks the verbatim token.

use super::{
    Action, Block, Controller, Issue, Panel, PolicyIssue, Rc, Rule, Selection, UiLocale, caption,
    copy, make_pill_button, power_endurance, tr,
};
use crate::domains::{append_tile_to_grid, build_list_row, build_tile_grid};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;
use power_endurance::Controllers;

fn identity(name: &str, slot: &str) -> String {
    format!("{name} · {slot}")
}

fn describe(loc: UiLocale, current: Option<&str>, choices: &[String]) -> String {
    let active = current
        .map(|s| copy::profile(loc, s))
        .unwrap_or_else(|| tr(loc, "未知", "Unknown"));
    let mut line = format!("{} {active}", tr(loc, "当前", "Current"));
    if !choices.is_empty() {
        line.push_str("  ·  ");
        line.push_str(tr(loc, "可见档位", "Reported modes"));
        line.push(' ');
        line.push_str(
            &choices
                .iter()
                .map(|v| copy::profile(loc, v))
                .collect::<Vec<_>>()
                .join(" / "),
        );
    }
    line
}

pub(super) fn buttons(
    loc: UiLocale,
    choices: &[String],
    current: &str,
    previous: Option<&str>,
    mut connect: impl FnMut(&gtk4::Button, Selection),
) -> gtk4::FlowBox {
    let grid = build_tile_grid(3);
    for choice in choices.iter().filter(|s| power_endurance::selectable(s)) {
        let title = copy::profile(loc, choice);
        let undo = Some(choice.as_str()) == previous;
        let label = if undo {
            format!("{} {title}", tr(loc, "恢复到", "Restore"))
        } else {
            title.into()
        };
        let selected = choice == current;
        let pill = make_pill_button(&label, selected);
        pill.set_sensitive(!selected);
        pill.set_tooltip_text(Some(&format!("{label} · {choice}")));
        pill.add_css_class("nd-user-content");
        if let Some(label) = pill.child().and_downcast::<gtk4::Label>() {
            label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            label.set_max_width_chars(24);
            label.add_css_class("nd-user-content");
        }
        if !selected {
            connect(
                &pill,
                if undo {
                    Selection::Undo
                } else {
                    Selection::Preset(choice.to_owned())
                },
            );
        }
        append_tile_to_grid(&grid, &pill, 0);
    }
    grid
}

pub(super) fn confirmation(
    loc: UiLocale,
    rule: Rule,
    undo: bool,
    name: &str,
    old: &str,
    target: &str,
) -> libadwaita::AlertDialog {
    let title = if undo {
        tr(loc, "恢复之前的平台档位？", "Restore the previous profile?")
    } else {
        tr(loc, "切换平台档位？", "Change platform profile?")
    };
    let body = copy::confirm(loc, rule, undo);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    let effect = caption(&format!(
        "{name}\n{} → {}\n{old} → {target}",
        copy::profile(loc, old),
        copy::profile(loc, target)
    ));
    effect.add_css_class("nd-user-content");
    dialog.set_extra_child(Some(&effect));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "apply",
        if undo {
            tr(loc, "确认撤销", "Undo")
        } else {
            tr(loc, "确认切换", "Change profile")
        },
    );
    dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

impl Panel {
    pub(super) fn controls(self: &Rc<Self>, result: Result<Controllers, Issue>, rule: Rule) {
        let loc = self.loc;
        let view = match result {
            Err(issue) => {
                self.rows.append(&caption(copy::problem(loc, issue)));
                return;
            }
            Ok(view) => view,
        };
        if view.partial {
            self.rows.append(&caption(tr(
                loc,
                "部分控制器无法确认，平台档位只能查看。",
                "Some controllers could not be verified. Profiles are view only.",
            )));
        }
        if let Some(legacy) = view.legacy {
            let row = build_list_row(
                None,
                tr(loc, "平台汇总档位", "Combined platform profile"),
                Some(&describe(loc, legacy.current.as_deref(), &legacy.choices)),
                false,
            );
            if let Some(sub) = row.subtitle {
                sub.add_css_class("nd-user-content");
            }
            self.rows.append(&row.root);
            self.rows.append(&caption(tr(loc,
                "旧接口可能同时更改多个控制器，无法分别恢复，因此只能查看。",
                "The legacy interface may change multiple controllers together. Each cannot be restored separately, so this is view only.")));
        } else if view.devices.is_empty() && !view.partial {
            self.rows.append(&caption(tr(
                loc,
                "未检测到可用的平台档位接口。",
                "No supported platform profile interface was found.",
            )));
        }
        let mut ppd = false;
        for device in view.devices {
            ppd |= matches!(
                device.action,
                Err(Issue::Blocked(Block::Policy(PolicyIssue::Ppd)))
            );
            self.controller(device, rule, view.partial);
        }
        if ppd {
            let button =
                make_pill_button(tr(loc, "打开性能模式", "Open performance profiles"), false);
            let weak = Rc::downgrade(self);
            let epoch = self.generation.get();
            button.connect_clicked(move |_| {
                if let Some(panel) = weak.upgrade().filter(|p| p.generation.get() == epoch) {
                    panel
                        .coord
                        .navigate_to(StudioTab::PerformanceGaming, "perf-modes");
                }
            });
            self.rows.append(&button);
        }
    }

    fn controller(self: &Rc<Self>, device: Controller, rule: Rule, partial: bool) {
        let loc = self.loc;
        let name = identity(&device.name, &device.slot);
        let row = build_list_row(
            Some("speedometer-symbolic"),
            &name,
            Some(&describe(loc, device.current.as_deref(), &device.choices)),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub) = row.subtitle {
            sub.add_css_class("nd-user-content");
        }
        self.rows.append(&row.root);
        let action = match device.action {
            Err(issue) => {
                self.rows.append(&caption(copy::problem(loc, issue)));
                if let Issue::Blocked(Block::Policy(PolicyIssue::Manager(manager))) = issue {
                    let label = caption(manager);
                    label.add_css_class("nd-user-content");
                    self.rows.append(&label);
                }
                return;
            }
            Ok(action) => action,
        };
        if self.rt.read_only_mode || partial {
            self.rows.append(&caption(tr(
                loc,
                "只读模式，无法更改档位。",
                "Profiles cannot be changed in read-only mode.",
            )));
            return;
        }
        let previous = action.proposed(&Selection::Undo);
        let generation = self.generation.get();
        let grid = buttons(
            loc,
            &device.choices,
            action.current(),
            previous.as_deref(),
            |button, selection| {
                let Some(target) = action.proposed(&selection) else {
                    button.set_sensitive(false);
                    return;
                };
                let weak = Rc::downgrade(self);
                let name = name.clone();
                let action = action.clone();
                button.connect_clicked(move |button| {
                    let Some(panel) = weak.upgrade().filter(|p| p.generation.get() == generation)
                    else {
                        return;
                    };
                    if !button.is_mapped()
                        || panel.rt.read_only_mode
                        || panel.active.borrow().is_some()
                    {
                        return;
                    }
                    let dialog = confirmation(
                        loc,
                        rule,
                        selection == Selection::Undo,
                        &name,
                        action.current(),
                        &target,
                    );
                    panel.confirm(button, &dialog, action.clone(), selection.clone());
                });
            },
        );
        self.rows.append(&grid);
    }

    fn confirm(
        self: &Rc<Self>,
        button: &gtk4::Button,
        dialog: &libadwaita::AlertDialog,
        action: Action,
        selection: Selection,
    ) {
        let generation = self.generation.get();
        let ui = self.coord.generation();
        let id = self.prompt.get().wrapping_add(1);
        self.prompt.set(id);
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if let Some(panel) = weak.upgrade().filter(|p| {
                p.prompt.get() == id
                    && p.generation.get() == generation
                    && p.coord.generation() == ui
            }) {
                panel.prompt.set(id.wrapping_add(1));
                if response == "apply" {
                    panel.start(Some((action.clone(), selection.clone())));
                }
            }
        });
        dialog.present(Some(button));
    }
}
