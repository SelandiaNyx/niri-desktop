//! On-demand sched_ext service defaults in the existing silicon card.
//! The header shows live state separately. No file scan on page load or
//! global refresh. Unmap expires every reviewed choice and open prompt.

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
    system_ops::config_manager::scx_policy::{Backend, Problem, Review, Scheduler, Selection},
};
use std::{cell::Cell, rc::Rc};

pub(super) fn build(rt: &StudioRuntime, coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    assemble(rt, coord, loc).0
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<Panel>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let header = build_list_row(
        None,
        tr(loc, "扩展调度预设", "sched_ext defaults"),
        Some(tr(
            loc,
            "只更新现有配置，不启停服务。无法核实当前调度器的归属与恢复方式，已停用热切换。",
            "Update existing files only. Live switching is unavailable because ownership and recovery cannot be verified.",
        )),
        false,
    );
    if let Some(label) = &header.subtitle {
        wrap(label);
    }
    let check = make_pill_button(tr(loc, "检查预设", "Check defaults"), false);
    header.trailing.append(&check);
    root.append(&header.root);
    let status = caption("");
    let rows = build_list();
    let details = gtk4::Expander::new(Some(tr(loc, "生效条件与限制", "When changes apply")));
    details.set_child(Some(&caption(copy::effects(loc))));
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
        generation: Cell::new(0),
        prompt: Cell::new(0),
        busy: Cell::new(false),
    });
    panel.clear();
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

fn wrap(label: &gtk4::Label) {
    label.set_single_line_mode(false);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::None);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_tooltip_text(None);
}

struct Panel {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    check: glib::WeakRef<gtk4::Button>,
    status: gtk4::Label,
    rows: gtk4::Box,
    details: gtk4::Expander,
    generation: Cell<u64>,
    prompt: Cell<u64>,
    busy: Cell<bool>,
}

#[derive(Clone)]
struct Prepared {
    review: Review,
    choices: Vec<(Selection, Option<Scheduler>)>,
}

impl Prepared {
    fn new(review: Review) -> Self {
        let choices = review
            .available()
            .iter()
            .copied()
            .map(Selection::Set)
            .chain([Selection::Undo])
            .filter_map(|item| review.preview(item).ok().map(|after| (item, after)))
            .collect();
        Self { review, choices }
    }
}

type View = Result<Prepared, Problem>;
type Outcome = Option<Result<Selection, Problem>>;

impl Panel {
    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.tell("");
        clear_box_children(&self.rows);
        self.rows.set_visible(false);
        self.details.set_expanded(false);
    }

    fn tell(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
    }

    fn show(self: &Rc<Self>, service: View, loader: View, outcome: Outcome) {
        self.clear();
        let loc = self.loc;
        let summary = match outcome {
            Some(Ok(Selection::Undo)) => tr(
                loc,
                "已核实撤销。当前调度不变。",
                "Undo verified. Live scheduling is unchanged.",
            ),
            Some(Ok(Selection::Set(_))) => tr(
                loc,
                "已保存并核实预设。服务下次启动时才可能生效。",
                "Default saved and verified. It may apply at the next service start.",
            ),
            Some(Err(issue)) => copy::problem(loc, issue),
            None if self.rt.read_only_mode => tr(loc, "只读预览。", "Read-only preview."),
            None => "",
        };
        self.tell(summary);
        for (backend, view) in [(Backend::Service, service), (Backend::Loader, loader)] {
            let label = backend.unit();
            let summary = match &view {
                Ok(prepared) => copy::summary(loc, prepared),
                Err(issue) => copy::problem(loc, *issue).to_owned(),
            };
            let row = build_list_row(None, label, Some(&summary), false);
            row.title.add_css_class("nd-user-content");
            if let Some(sub) = &row.subtitle {
                wrap(sub);
                if view.is_ok() {
                    sub.add_css_class("nd-user-content");
                }
            }
            match view {
                Ok(prepared) if !self.rt.read_only_mode => self.picker(&row.trailing, prepared),
                Err(Problem::Missing | Problem::Program) if backend == Backend::Service => {
                    let store = make_pill_button(tr(loc, "查看软件商店", "View store"), false);
                    let coord = self.coord.clone();
                    store.connect_clicked(move |_| {
                        coord.navigate_to(
                            niridesk_ipc::StudioTab::PackagesSecurity,
                            "pkg-app-store",
                        );
                    });
                    row.trailing.append(&store);
                }
                _ => {}
            }
            self.rows.append(&row.root);
        }
        self.rows.set_visible(true);
    }

    fn picker(self: &Rc<Self>, trailing: &gtk4::Box, prepared: Prepared) {
        let loc = self.loc;
        if prepared.choices.is_empty() {
            return;
        }
        let mut labels = vec![tr(loc, "选择操作", "Choose action")];
        for (item, _) in &prepared.choices {
            labels.push(match item {
                Selection::Set(name) => name.name(),
                Selection::Undo => tr(loc, "撤销上次保存", "Undo last save"),
            });
        }
        let picker = gtk4::DropDown::from_strings(&labels);
        picker.add_css_class("nd-user-content");
        picker.update_property(&[gtk4::accessible::Property::Label(
            prepared.review.backend().unit(),
        )]);
        set_pointer(&picker);
        let preview = make_pill_button(tr(loc, "预览", "Preview"), false);
        preview.set_sensitive(false);
        let button = preview.downgrade();
        let count = prepared.choices.len();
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
        preview.connect_clicked(move |button| {
            if let Some(panel) = weak.upgrade().filter(|p| p.generation.get() == generation)
                && let Some(dropdown) = dropdown.upgrade()
                && let Some(index) = dropdown.selected().checked_sub(1)
                && let Some(&(item, after)) = prepared.choices.get(index as usize)
            {
                panel.confirm(button, prepared.review.clone(), item, after);
            }
        });
    }

    fn confirm(
        self: &Rc<Self>,
        button: &gtk4::Button,
        review: Review,
        selection: Selection,
        after: Option<Scheduler>,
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
            tr(self.loc, "撤销全局预设", "Undo global default")
        } else {
            tr(self.loc, "保存全局预设", "Save global default")
        };
        super::super::confirm_destructive_with_cancel(
            Some(button),
            label,
            &copy::confirm(self.loc, &review, after),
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
        let epoch = self.generation.get();
        let ui = self.coord.generation();
        self.tell(if approved.is_some() {
            tr(
                self.loc,
                "正在复核文件并等待授权…",
                "Checking the file and waiting for authorization…",
            )
        } else {
            tr(self.loc, "正在检查本机预设…", "Checking local defaults…")
        });
        let weak = Rc::downgrade(self);
        // Always release the lock on a still-live panel, even when its
        // domain changed mid-operation. Never apply a stale result.
        self.rt.spawn_on_main(
            async move {
                let files = ConfigFilesManager::from_default_paths();
                let outcome = if let Some((review, selection)) = approved {
                    Some(files.apply_scx(&review, selection).await.map(|_| selection))
                } else {
                    None
                };
                let service = files.review_scx_service().map(Prepared::new);
                let loader = files.review_scx_loader().map(Prepared::new);
                (service, loader, outcome)
            },
            move |(service, loader, outcome)| {
                let Some(panel) = weak.upgrade() else { return };
                panel.busy.set(false);
                if let Some(check) = panel.check.upgrade() {
                    check.set_sensitive(true);
                    if epoch == panel.generation.get()
                        && ui == panel.coord.generation()
                        && check.is_mapped()
                    {
                        panel.show(service, loader, outcome);
                    }
                }
            },
        );
    }
}
