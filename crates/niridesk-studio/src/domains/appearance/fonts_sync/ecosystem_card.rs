//! Existing appearance-ecosystem card. The tile grid narrows a fixed chooser.
//! A worker captures the selected resource, source revision and both diffs.
//! Confirmation can consume only that exact generation. No follow-on writes
//! after a conflict. A page rebuild invalidates all old confirmations.

mod copy;
mod dialog;
#[cfg(test)]
mod tests;
mod widgets;

use super::super::AppearanceSyncHooks;
use crate::{
    domains::DomainCoordinator,
    runtime::{AppearanceStatus, StudioRuntime, inspect_publication, inspect_subscriptions},
};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceDocument,
    theme_publication::{Issue, Review, Selection, Target},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};
use widgets::Widgets;

#[derive(Clone, Copy)]
enum Change {
    Apply(bool),
    Undo,
    Stop,
}

struct Snapshot {
    selection: Selection,
    review: Result<Review, Issue>,
    diff: String,
    reverse: String,
}

impl Snapshot {
    fn read(
        target: Target,
        doc: Option<Arc<AppearanceDocument>>,
        scale: f64,
    ) -> Result<Self, Issue> {
        let selection = Selection::open(target)?;
        let review = match doc {
            Some(d) => inspect_publication(&d, &selection, scale),
            None => selection.recovery(),
        };
        let mut diff = String::new();
        let mut reverse = String::new();
        if let Ok(view) = &review {
            if view.changed() {
                diff = view.preview(false)?;
            }
            if view.can_undo() {
                reverse = view.preview(true)?;
            }
        }
        Ok(Self {
            selection,
            review,
            diff,
            reverse,
        })
    }

    fn submit(&self, change: Change) -> Result<(), Issue> {
        match change {
            Change::Apply(follow) => self.review.as_ref().map_err(|e| *e)?.apply(follow),
            Change::Undo => self.review.as_ref().map_err(|e| *e)?.undo(),
            Change::Stop => self.selection.stop(),
        }
    }
}

struct Controller {
    rt: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    ui: Widgets,
    files: RefCell<Vec<Target>>,
    current: RefCell<Option<Arc<Snapshot>>>,
    epoch: Cell<u64>,
    probes: Cell<u64>,
    switching: Cell<bool>,
    writing: Cell<bool>,
}

impl Controller {
    fn selected(&self) -> Option<Target> {
        self.files
            .borrow()
            .get(self.ui.files.selected() as usize)
            .copied()
    }

    fn select(self: &Rc<Self>, name: &str) {
        if self.writing.get() {
            return;
        }
        self.switching.set(true);
        self.files.replace(self.ui.select(name, self.loc));
        self.switching.set(false);
        self.ui.show_receipt("");
        self.refresh();
    }

    fn probe(self: &Rc<Self>) {
        if !self.ui.files.is_mapped() {
            return;
        }
        let doc = self.rt.appearance.reviewed();
        let ticket = self.probes.get().saturating_add(1);
        self.probes.set(ticket);
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::task::spawn_blocking(move || inspect_subscriptions(doc.as_deref()))
                    .await
                    .unwrap_or_default()
            },
            move |items| {
                if let Some(c) = weak.upgrade()
                    && ticket == c.probes.get()
                {
                    c.ui.show_probes(items, c.loc);
                }
            },
        );
    }

    fn clear(&self) -> u64 {
        let ticket = self.epoch.get().saturating_add(1);
        self.epoch.set(ticket);
        self.current.take();
        for btn in [&self.ui.apply, &self.ui.stop, &self.ui.undo] {
            btn.set_sensitive(false);
        }
        ticket
    }

    fn refresh(self: &Rc<Self>) {
        if self.writing.get() || self.switching.get() {
            return;
        }
        let ticket = self.clear();
        let Some(target) = self.selected() else {
            return;
        };
        self.ui.path.set_text(&copy::path(target));
        self.ui.help.set_text(copy::warning(target, self.loc));
        self.ui
            .status
            .set_text(tr(self.loc, "正在核对文件…", "Checking this file…"));
        if !self.ui.files.is_mapped() {
            return;
        }
        let weak = Rc::downgrade(self);
        let scale = self.rt.theme_state.borrow().output_scale;
        let doc = self.rt.appearance.reviewed();
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::task::spawn_blocking(move || Snapshot::read(target, doc, scale))
                    .await
                    .unwrap_or(Err(Issue::Unverified))
            },
            move |result| {
                if let Some(c) = weak.upgrade()
                    && c.epoch.get() == ticket
                    && c.selected() == Some(target)
                {
                    c.present(result);
                }
            },
        );
    }

    fn present(&self, result: Result<Snapshot, Issue>) {
        let snapshot = match result {
            Ok(view) => view,
            Err(e) => {
                self.ui.status.set_text(copy::issue(self.loc, e));
                return;
            }
        };
        let editable = !self.rt.read_only_mode;
        self.ui
            .stop
            .set_sensitive(editable && snapshot.selection.follows());
        let status = match &snapshot.review {
            Ok(view) => {
                self.ui.apply.set_sensitive(
                    editable
                        && view.blocked().is_none()
                        && (view.changed() || !view.follows() || view.paused()),
                );
                self.ui.undo.set_sensitive(editable && view.can_undo());
                copy::status(view, self.loc)
            }
            Err(e) => copy::issue(self.loc, *e),
        };
        self.ui.status.set_text(if editable {
            status
        } else {
            tr(self.loc, "预览模式，只读。", "Preview mode. Read-only.")
        });
        self.current.replace(Some(Arc::new(snapshot)));
    }

    fn confirm(self: &Rc<Self>, change: Change) {
        if self.writing.get() || self.rt.read_only_mode {
            return;
        }
        let Some(snapshot) = self.current.borrow().clone() else {
            return;
        };
        let Some(window) = self
            .ui
            .files
            .root()
            .and_then(|w| w.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let Some((dialog, follow)) = dialog::build(&snapshot, change, self.loc) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let generation = self.coord.generation();
        let ticket = self.epoch.get();
        dialog.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |resp| {
            if resp != "commit" {
                return;
            }
            let Some(c) = weak.upgrade() else { return };
            if ticket != c.epoch.get()
                || c.coord.generation() != generation
                || !c.ui.files.is_mapped()
                || c.selected() != Some(snapshot.selection.target())
            {
                c.coord.toast(copy::issue(c.loc, Issue::Changed));
                return;
            }
            let change = if matches!(change, Change::Apply(_)) {
                Change::Apply(follow.is_active())
            } else {
                change
            };
            c.submit(snapshot, change);
        });
    }

    fn set_busy(&self, busy: bool) {
        self.writing.set(busy);
        self.ui.grid.set_sensitive(!busy);
        self.ui.files.set_sensitive(!busy);
        self.ui.refresh.set_sensitive(!busy);
    }

    fn submit(self: &Rc<Self>, snapshot: Arc<Snapshot>, change: Change) {
        self.clear();
        self.set_busy(true);
        self.ui
            .status
            .set_text(tr(self.loc, "正在保存并核对…", "Saving and checking…"));
        self.ui.show_receipt("");
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::task::spawn_blocking(move || snapshot.submit(change))
                    .await
                    .unwrap_or(Err(Issue::Unverified))
            },
            move |result| {
                let Some(c) = weak.upgrade() else { return };
                c.set_busy(false);
                let text = match result {
                    Err(e) => copy::issue(c.loc, e),
                    Ok(()) => match change {
                        Change::Apply(true) => tr(
                            c.loc,
                            "已核对文件并开启跟随。",
                            "File verified. Following is on.",
                        ),
                        Change::Apply(false) => tr(
                            c.loc,
                            "已核对保存结果。不会自动更新。",
                            "Save verified. Automatic updates are off.",
                        ),
                        Change::Undo => tr(
                            c.loc,
                            "已恢复原状并停止跟随。",
                            "Previous state restored. Automatic updates are off.",
                        ),
                        Change::Stop => tr(
                            c.loc,
                            "已停止跟随，应用文件未改变。",
                            "Following stopped. The app file is unchanged.",
                        ),
                    },
                };
                c.ui.show_receipt(text);
                c.coord.toast(text);
                c.refresh();
                c.probe();
            },
        );
    }

    fn wire(self: &Rc<Self>) {
        for &(name, ref button, _) in &self.ui.chips {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(c) = weak.upgrade() {
                    c.select(name)
                }
            });
        }
        for (button, action) in [
            (&self.ui.apply, Change::Apply(false)),
            (&self.ui.undo, Change::Undo),
            (&self.ui.stop, Change::Stop),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(c) = weak.upgrade() {
                    c.confirm(action)
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.ui.files.connect_selected_notify(move |_| {
            if let Some(c) = weak.upgrade()
                && !c.switching.get()
            {
                c.ui.show_receipt("");
                c.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.ui.refresh.connect_clicked(move |_| {
            if let Some(c) = weak.upgrade() {
                c.ui.show_receipt("");
                c.rt.refresh_appearance();
            }
        });
        let weak = Rc::downgrade(self);
        self.ui.files.connect_map(move |_| {
            if let Some(c) = weak.upgrade() {
                c.probe();
                c.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.ui.files.connect_unmap(move |_| {
            if let Some(c) = weak.upgrade() {
                c.probes.set(c.probes.get().saturating_add(1));
                c.clear();
            }
        });
    }
}

pub(in crate::domains::appearance) fn build_ecosystem_sync_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    _hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, ui) = Widgets::build(loc);
    let controller = Rc::new(Controller {
        rt: runtime.clone(),
        coord: coord.clone(),
        loc,
        ui,
        current: RefCell::default(),
        files: RefCell::default(),
        epoch: Cell::default(),
        probes: Cell::default(),
        switching: Cell::default(),
        writing: Cell::default(),
    });
    controller.wire();
    controller.select("Niri");
    let weak = Rc::downgrade(&controller);
    let status: Rc<dyn Fn(AppearanceStatus, bool)> = Rc::new(move |phase, _| {
        if let Some(c) = weak.upgrade()
            && !c.writing.get()
        {
            if phase.busy() {
                c.clear();
                c.probes.set(c.probes.get().saturating_add(1));
                c.ui.status.set_text(phase.message(c.loc));
            } else {
                c.probe();
                c.refresh();
            }
        }
    });
    runtime.appearance.on_status(&status);
    card.connect_destroy(move |_| {
        let _lease = (&controller, &status);
    });
    card
}
