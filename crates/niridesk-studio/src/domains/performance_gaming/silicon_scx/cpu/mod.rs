//! Explicit CPUFreq inspection inside the existing scheduler card. Every
//! review belongs to one mapped page. Leaving it expires the dialog and
//! vetoes authorization until the helper has received its commit frame.

mod copy;
mod render;
mod review;
#[cfg(test)]
mod tests;

use crate::{
    domains::{
        DomainCoordinator, build_list_row, clear_box_children, make_pill_button, set_pointer,
    },
    runtime::StudioRuntime,
};
use gtk4::{glib, prelude::*};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::deep_kernel::cpu_power::{
    self, Action, Control, Inventory, Issue, Key, Policy, Report, Selection,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn build(rt: &StudioRuntime, coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    assemble(rt, coord, loc).0
}

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.);
    wrap(&label);
    label
}

fn wrap(label: &gtk4::Label) {
    label.set_single_line_mode(false);
    label.set_ellipsize(gtk4::pango::EllipsizeMode::None);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_max_width_chars(58);
    label.set_tooltip_text(None);
}

fn assemble(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<Panel>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let header = build_list_row(
        None,
        tr(loc, "调频与加速", "Frequency scaling and boost"),
        Some(tr(
            loc,
            "按共享调频设置的处理器组查看。更改只影响当前运行状态。",
            "Check which processors share settings. Changes affect the running system only.",
        )),
        false,
    );
    if let Some(sub) = &header.subtitle {
        wrap(sub);
    }
    let check = make_pill_button(tr(loc, "检查策略", "Check policies"), false);
    check.set_sensitive(!rt.read_only_mode);
    header.trailing.append(&check);
    root.append(&header.root);
    let status = caption("");
    root.append(&status);
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.append(&rows);
    let panel = Rc::new(Panel {
        rt: rt.clone(),
        coord: coord.clone(),
        loc,
        check: check.downgrade(),
        status,
        rows,
        epoch: Cell::new(0),
        busy: Cell::new(false),
        prompt: RefCell::new(None),
        active: RefCell::new(None),
    });
    panel.invalidate();
    let owner = panel.clone();
    check.connect_clicked(move |_| owner.start(None));
    let weak = Rc::downgrade(&panel);
    root.connect_unmap(move |_| {
        if let Some(panel) = weak.upgrade() {
            panel.invalidate();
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
    epoch: Cell<u64>,
    busy: Cell<bool>,
    prompt: RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>,
    active: RefCell<Option<Arc<AtomicBool>>>,
}

/// Only a kernel-backed Action can enter authorization. Test controls
/// exercise the same GTK state machine without constructing an authority.
#[derive(Clone)]
enum Grant {
    Verified(Action),
    #[cfg(test)]
    Demo,
}

struct Page {
    settings: Inventory,
    access: BTreeMap<Key, Result<Grant, Issue>>,
}

impl From<Report> for Page {
    fn from(report: Report) -> Self {
        let access = report
            .settings
            .controls()
            .map(|field| {
                (
                    field.key,
                    report.action(field.key).cloned().map(Grant::Verified),
                )
            })
            .collect();
        Self {
            settings: report.settings,
            access,
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(active) = self.active.get_mut().take() {
            active.store(false, Ordering::Release);
        }
    }
}

impl Panel {
    fn invalidate(&self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        if let Some(active) = self.active.take() {
            active.store(false, Ordering::Release);
        }
        let prompt = self.prompt.take().and_then(|w| w.upgrade());
        if let Some(prompt) = prompt {
            prompt.force_close();
        }
        clear_box_children(&self.rows);
        self.rows.set_visible(false);
        self.tell(if self.rt.read_only_mode {
            tr(self.loc, "只读预览。", "Read-only preview.")
        } else {
            ""
        });
    }

    fn tell(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
    }

    fn start(self: &Rc<Self>, approved: Option<(Action, Selection)>) {
        let Some(check) = self.check.upgrade().filter(|b| b.is_mapped()) else {
            return;
        };
        if self.busy.get() || self.rt.read_only_mode {
            return;
        }
        self.invalidate();
        self.busy.set(true);
        check.set_sensitive(false);
        let epoch = self.epoch.get();
        let generation = self.coord.generation();
        let active = Arc::new(AtomicBool::new(true));
        self.active.replace(Some(active.clone()));
        self.tell(if approved.is_some() {
            tr(
                self.loc,
                "正在复核处理器组并等待授权…",
                "Checking processor groups and waiting for authorization…",
            )
        } else {
            tr(
                self.loc,
                "正在检查调频设置和电源管理服务…",
                "Checking frequency settings and power management services…",
            )
        });
        let weak = Rc::downgrade(self);
        // A stale worker must release its own busy flag, even if the
        // coordinator has advanced. Only the mapped generation renders.
        self.rt.spawn_on_main(
            async move {
                let mut focus = None;
                let mut verify = None;
                let mut outcome = None;
                if let Some((action, selection)) = approved {
                    focus = action.key().policy();
                    verify = action
                        .proposed(&selection)
                        .map(|target| (action.key(), target));
                    let undo = selection == Selection::Undo;
                    outcome = Some(action.apply(selection, active).await.map(|()| undo));
                }
                let page = tokio::task::spawn_blocking(cpu_power::inspect)
                    .await
                    .unwrap_or(Err(Issue::Unavailable))
                    .map(Page::from);
                // A successful receipt describes the completed write. If the
                // following refresh disagrees, don't claim it is still in force.
                if matches!(outcome, Some(Ok(_)))
                    && !verify.is_some_and(|(key, expected)| {
                        page.as_ref().is_ok_and(|p| {
                            p.settings.controls().any(|field| {
                                field.key == key && field.current.as_ref() == Some(&expected)
                            })
                        })
                    })
                {
                    outcome = Some(Err(Issue::Unconfirmed));
                }
                (page, outcome, focus)
            },
            move |(page, outcome, focus)| {
                let Some(panel) = weak.upgrade() else { return };
                panel.busy.set(false);
                panel.active.take();
                if let Some(check) = panel.check.upgrade() {
                    check.set_sensitive(!panel.rt.read_only_mode);
                    if panel.epoch.get() == epoch
                        && panel.coord.generation() == generation
                        && check.is_mapped()
                    {
                        panel.show(page, outcome, focus);
                    }
                }
            },
        );
    }
}
