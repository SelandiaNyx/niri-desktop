//! Explicit login policy review inside perf-usb-power. Page load, sync and
//! filtering never open a file or contact login1. Each selection is bound
//! to the reviewed revision and expires on unmap or a newer inspection.

mod copy;
#[cfg(test)]
mod tests;

use crate::{
    domains::{
        DomainCoordinator, build_list, build_list_row, clear_box_children, make_pill_button,
        set_pointer,
    },
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ConfigFilesManager,
    system_ops::config_manager::login_power::{
        self, Action, Change, Inhibitors, Key, Loaded, PATH, Problem, Review, Runtime, Selection,
    },
};
use std::{cell::Cell, rc::Rc};

pub(super) fn build(rt: &StudioRuntime, coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    assemble(rt, coord, loc).0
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
        Some("system-shutdown-symbolic"),
        tr(loc, "电源键与合盖", "Power key and lid"),
        Some(tr(
            loc,
            "按需对比全局配置与登录服务当前策略。保存时不重载服务。",
            "Compare global settings with the loaded policy on request. Saving leaves the running service alone.",
        )),
        false,
    );
    let check = make_pill_button(tr(loc, "检查策略", "Check policy"), false);
    row.trailing.append(&check);
    header.append(&row.root);
    root.append(&header);
    let status = caption();
    let rows = build_list();
    let details = gtk4::Expander::new(Some(tr(
        loc,
        "其他合盖场景、长按与抑制请求",
        "Other lid actions, long press and inhibitors",
    )));
    let text = caption();
    let fields = caption();
    fields.add_css_class("nd-user-content");
    fields.set_selectable(true);
    fields.set_text(&format!("{PATH}\n{}", Key::ALL.map(Key::name).join("\n")));
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content.append(&text);
    content.append(&fields);
    details.set_child(Some(&content));
    root.append(&status);
    root.append(&rows);
    root.append(&details);
    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        check: check.downgrade(),
        status,
        rows,
        details,
        text,
        generation: Cell::new(0),
        prompt: Cell::new(0),
        busy: Cell::new(false),
    });
    panel.clear();
    // The header button owns the controller. Dynamic rows and modal
    // callbacks hold weak references and can never keep the panel alive.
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
    rows: gtk4::Box,
    details: gtk4::Expander,
    text: gtk4::Label,
    generation: Cell<u64>,
    prompt: Cell<u64>,
    busy: Cell<bool>,
}

#[derive(Clone)]
struct Prepared {
    review: Review,
    choices: Vec<(Selection, Change)>,
}

impl Prepared {
    // Parse the bounded document on the worker, including the exact undo
    // candidate. GTK only receives typed actions and comparisons.
    fn new(review: Review) -> Self {
        let choices = Key::EDITABLE
            .into_iter()
            .flat_map(|key| Action::EDITABLE.map(|a| Selection::Set(key, a)))
            .chain([Selection::Undo])
            .filter_map(|item| review.preview(item).ok().map(|change| (item, change)))
            .collect();
        Self { review, choices }
    }
}

impl Panel {
    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.tell("");
        self.text.set_text("");
        self.details.set_expanded(false);
        self.details.set_visible(false);
        clear_box_children(&self.rows);
        self.rows.set_visible(false);
    }

    fn tell(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
    }

    fn show(
        self: &Rc<Self>,
        result: Result<Prepared, Problem>,
        live: Option<Runtime>,
        applied: Option<Selection>,
    ) {
        self.clear();
        let loc = self.loc;
        let mut notes = Vec::new();
        let view = match &result {
            Ok(prepared) => {
                if let Some(selection) = applied {
                    notes.push(if selection == Selection::Undo {
                        tr(loc, "已撤销并核实文件。", "Undo verified in the file.")
                    } else {
                        tr(loc, "已保存并核实文件。", "File saved and verified.")
                    });
                    notes.push(tr(loc, "登录服务下次读取配置时才可能生效。",
                        "The change can take effect the next time the login manager reads its configuration."));
                }
                Some(&prepared.review)
            }
            Err(problem) => {
                notes.push(copy::problem(loc, *problem));
                None
            }
        };
        if live.is_none() {
            notes.push(tr(loc, "无法核实正在运行的登录服务，已加载策略与抑制状态未知。",
                "The running login manager could not be verified. Its loaded policy and inhibitors are unknown."));
        }
        if live.is_some_and(|service| !service.standard_unit()) {
            notes.push(tr(loc, "当前登录服务与标准文件的关联未经核实。保存只会更新标准文件。", "The current login manager could not be linked to the standard files. Saving updates those files only."));
        }
        let has_source =
            live.is_some_and(Runtime::standard_unit) || view.is_some_and(Review::has_files);
        if !has_source && view.is_some() {
            notes.push(tr(
                loc,
                "未发现标准配置或可核实的登录服务，仅供查看。",
                "No standard configuration or verified login manager was found. View only.",
            ));
        } else if self.rt.read_only_mode {
            notes.push(tr(loc, "只读预览。", "Read-only preview."));
        }
        self.tell(&notes.join("\n"));
        if view.is_none() && live.is_none() {
            return;
        }
        let prepared = result
            .as_ref()
            .ok()
            .filter(|_| has_source && !self.rt.read_only_mode);
        for key in Key::EDITABLE {
            let mut summary = copy::comparison(loc, view, live, key);
            if let Some(warning) = copy::delegation(loc, live, key) {
                summary.push_str(&format!("\n{warning}"));
            }
            if let Some(policy) = view
                && let Err(issue) = policy.editable(key)
            {
                summary.push_str(&format!("\n{}", copy::problem(loc, issue)));
            }
            let row = build_list_row(None, copy::key(loc, key), Some(&summary), false);
            // A warning about a later override or delegated event must
            // remain legible without hovering the row.
            if let Some(sub) = &row.subtitle {
                sub.set_single_line_mode(false);
                sub.set_ellipsize(gtk4::pango::EllipsizeMode::None);
                sub.set_wrap(true);
                sub.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                sub.set_tooltip_text(None);
            }
            if let Some(prepared) = prepared {
                self.picker(&row.trailing, prepared, key);
            }
            self.rows.append(&row.root);
        }
        if let Some(prepared) = prepared
            && let Some((_, change)) = prepared
                .choices
                .iter()
                .find(|(item, _)| *item == Selection::Undo)
        {
            let row = build_list_row(
                None,
                tr(loc, "撤销上次保存", "Undo last save"),
                Some(copy::key(loc, change.key)),
                false,
            );
            let button = make_pill_button(tr(loc, "预览撤销", "Preview undo"), false);
            let change = *change;
            let review = prepared.review.clone();
            let generation = self.generation.get();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                if let Some(panel) = weak.upgrade().filter(|p| p.generation.get() == generation) {
                    panel.confirm(button, review.clone(), Selection::Undo, change);
                }
            });
            row.trailing.append(&button);
            self.rows.append(&row.root);
        }
        self.rows.set_visible(true);
        self.text.set_text(&copy::details(loc, view, live));
        self.details.set_visible(true);
    }

    fn picker(self: &Rc<Self>, trailing: &gtk4::Box, prepared: &Prepared, key: Key) {
        let loc = self.loc;
        let mut labels = vec![tr(loc, "选择动作", "Choose action")];
        let mut values = Vec::new();
        for &(item, change) in &prepared.choices {
            if let Selection::Set(field, action) = item
                && field == key
            {
                labels.push(copy::action(loc, action));
                values.push((item, change));
            }
        }
        if values.is_empty() {
            return;
        }
        let picker = gtk4::DropDown::from_strings(&labels);
        picker.update_property(&[gtk4::accessible::Property::Label(copy::key(loc, key))]);
        set_pointer(&picker);
        let preview = make_pill_button(tr(loc, "预览", "Preview"), false);
        preview.set_sensitive(false);
        let button = preview.downgrade();
        let count = values.len();
        picker.connect_selected_notify(move |picker| {
            if let Some(button) = button.upgrade() {
                button.set_sensitive((1..=count).contains(&(picker.selected() as usize)));
            }
        });
        trailing.append(&picker);
        trailing.append(&preview);
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        let dropdown = picker.downgrade();
        let review = prepared.review.clone();
        preview.connect_clicked(move |button| {
            if let Some(panel) = weak.upgrade().filter(|p| p.generation.get() == generation)
                && let Some(dropdown) = dropdown.upgrade()
                && let Some(index) = dropdown.selected().checked_sub(1)
                && let Some(&(item, change)) = values.get(index as usize)
            {
                panel.confirm(button, review.clone(), item, change);
            }
        });
    }

    fn confirm(
        self: &Rc<Self>,
        button: &gtk4::Button,
        review: Review,
        selection: Selection,
        change: Change,
    ) {
        if self.rt.read_only_mode || self.busy.get() || !button.is_mapped() {
            return;
        }
        let epoch = self.generation.get();
        let ui = self.coord.generation();
        let id = self.prompt.get().wrapping_add(1);
        self.prompt.set(id);
        let weak = Rc::downgrade(self);
        let cancel = weak.clone();
        let label = if selection == Selection::Undo {
            tr(self.loc, "撤销全局策略", "Undo global policy")
        } else {
            tr(self.loc, "保存全局策略", "Save global policy")
        };
        super::super::confirm_destructive_with_cancel(
            Some(button),
            label,
            &copy::confirm(self.loc, change),
            label,
            self.loc,
            move || {
                if let Some(panel) = weak.upgrade().filter(|p| {
                    p.prompt.get() == id
                        && p.generation.get() == epoch
                        && p.coord.generation() == ui
                }) {
                    panel.start(Some((review, selection)));
                }
            },
            move || {
                if let Some(panel) = cancel.upgrade().filter(|p| p.prompt.get() == id) {
                    panel.prompt.set(id.wrapping_add(1));
                }
            },
        );
    }

    fn start(self: &Rc<Self>, approved: Option<(Review, Selection)>) {
        let Some(check) = self.check.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        if self.busy.get() || (self.rt.read_only_mode && approved.is_some()) {
            return;
        }
        self.busy.set(true);
        self.clear();
        check.set_sensitive(false);
        let generation = self.generation.get();
        let applied = approved.as_ref().map(|(_, item)| *item);
        self.tell(if applied.is_some() {
            tr(
                self.loc,
                "正在核对文件并等待授权…",
                "Checking files and waiting for authorization…",
            )
        } else {
            tr(
                self.loc,
                "正在核对全局配置与当前策略…",
                "Checking global settings and loaded policy…",
            )
        });
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                let files = ConfigFilesManager::from_default_paths();
                let result = if let Some((review, selection)) = approved {
                    files.apply_login_power(&review, selection).await
                } else {
                    files.review_login_power()
                };
                (result.map(Prepared::new), login_power::running().await)
            },
            move |(result, live)| {
                let Some(panel) = weak.upgrade() else { return };
                panel.busy.set(false);
                if let Some(check) = panel.check.upgrade() {
                    check.set_sensitive(true);
                    if generation == panel.generation.get() && check.is_mapped() {
                        panel.show(result, live, applied);
                    }
                }
            },
        );
    }
}
