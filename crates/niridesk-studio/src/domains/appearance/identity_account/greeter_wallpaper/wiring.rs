//! Asynchronous picture choice, review and authorization with one
//! outstanding ticket. Unmapping revokes permission to submit an image
//! after delayed authentication. The login shell card has no shared state.

use super::{
    Widgets, resolve_active_greeter_wallpaper_image,
    view::{self, Preview, Projection},
};
use crate::{
    domains::DomainCoordinator,
    runtime::{StudioInitialData, StudioRuntime},
};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WallpaperItem, WallpaperStateFile,
    greeter_wallpaper::{self as bg, Issue, Review},
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
struct Gate {
    next: Cell<u64>,
    active: Cell<Option<u64>>,
    allow: RefCell<Option<Arc<AtomicBool>>>,
}

impl Gate {
    fn begin(&self) -> Option<u64> {
        if self.active.get().is_some() {
            return None;
        }
        let ticket = self.next.get().checked_add(1)?;
        self.next.set(ticket);
        self.active.set(Some(ticket));
        Some(ticket)
    }

    fn revoke(&self) {
        self.active.set(None);
        if let Some(live) = self.allow.take() {
            live.store(false, Ordering::Release);
        }
    }

    fn permit(&self, ticket: u64) -> Option<Arc<AtomicBool>> {
        if self.active.get() != Some(ticket) || self.allow.borrow().is_some() {
            return None;
        }
        let flag = Arc::new(AtomicBool::new(true));
        self.allow.replace(Some(flag.clone()));
        Some(flag)
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.revoke();
    }
}

struct State {
    gate: Gate,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    generation: u64,
    loc: UiLocale,
    library: Arc<Vec<WallpaperItem>>,
    pane: glib::WeakRef<gtk4::Box>,
    buttons: [glib::WeakRef<gtk4::Button>; 4],
    note: glib::WeakRef<gtk4::Label>,
    project: Projection,
}

enum Selection {
    Active(Arc<Vec<WallpaperItem>>),
    Picked(PathBuf),
    Undo,
}

struct Prepared {
    review: Review,
    old: Option<Preview>,
    new: Option<Preview>,
}

async fn prepare(selection: Selection) -> Result<Prepared, Issue> {
    let review = match selection {
        Selection::Active(items) => {
            let reader = tokio::task::spawn_blocking(move || {
                resolve_active_greeter_wallpaper_image(&WallpaperStateFile::load_default(), &items)
            });
            let path = tokio::time::timeout(std::time::Duration::from_secs(5), reader)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .ok_or(Issue::Source)?;
            bg::prepare(&path).await?
        }
        Selection::Picked(path) => bg::prepare(&path).await?,
        Selection::Undo => bg::undo()?,
    };
    Ok(Prepared {
        old: review.before().map(Preview::from),
        new: review.after().map(Preview::from),
        review,
    })
}

impl State {
    fn visible(&self) -> bool {
        self.coord.generation() == self.generation
            && self.pane.upgrade().is_some_and(|pane| pane.is_mapped())
    }

    fn ready(&self, ticket: u64) -> bool {
        self.visible() && self.gate.active.get() == Some(ticket)
    }

    fn begin(&self, button: Option<&gtk4::Button>) -> Option<u64> {
        if !self.visible()
            || button
                .is_some_and(|b| self.runtime.read_only_mode || !b.is_mapped() || !b.is_sensitive())
        {
            return None;
        }
        let ticket = self.gate.begin()?;
        for button in &self.buttons {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(false);
            }
        }
        Some(ticket)
    }

    fn message(&self, msg: &str, error: bool) {
        if let Some(label) = self.note.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(msg);
        }
    }

    fn refresh(self: &Rc<Self>, result: Option<Result<bool, Issue>>) {
        let Some(ticket) = self.begin(None) else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.runtime, async {bg::status()}, move |status| {
            let Some(state) = weak.upgrade().filter(|s|s.ready(ticket)) else {return};
            state.gate.revoke();
            (state.project)(status);
            let loc = state.loc;
            match result {
                Some(Ok(false)) if status.file == Ok(true) => state.message(
                    tr(loc,"已核实公开副本和撤销记录。是否显示取决于登录器设置。",
                        "Public copy and undo record verified. The greeter settings determine when it appears."), false),
                Some(Ok(true)) => state.message(tr(loc,"已撤销并核实公开副本状态。",
                    "Publication undone and the public file checked."), false),
                Some(Err(issue)) => state.message(view::explanation(loc,issue),
                    !matches!(issue, Issue::Cancelled | Issue::NoUndo | Issue::Unchanged)),
                Some(Ok(_)) => state.message(view::explanation(loc,Issue::Unconfirmed),true),
                None => {}
            }
        });
    }

    fn finish(self: &Rc<Self>, result: Option<Result<bool, Issue>>) {
        self.gate.revoke();
        self.refresh(result)
    }

    fn review(self: &Rc<Self>, ticket: u64, selection: Selection) {
        if !self.ready(ticket) {
            return;
        }
        self.message(
            tr(
                self.loc,
                "正在准备公开副本预览…",
                "Preparing a public copy for review…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord
            .spawn_scoped(&self.runtime, prepare(selection), move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.ready(ticket)) else {
                    return;
                };
                match result {
                    Ok(prepared) => state.confirm(ticket, prepared),
                    Err(issue) => state.finish(Some(Err(issue))),
                }
            });
    }

    fn confirm(self: &Rc<Self>, ticket: u64, prepared: Prepared) {
        let Some(pane) = self.pane.upgrade() else {
            return;
        };
        let undo = prepared.review.is_undo();
        let dialog = view::dialog(self.loc, undo, prepared.old, prepared.new);
        let slot = RefCell::new(Some(prepared.review));
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, reply| {
            let Some(state) = weak.upgrade().filter(|s| s.ready(ticket)) else {
                return;
            };
            let Some(review) = slot.take() else { return };
            if reply != "confirm" || state.runtime.read_only_mode {
                state.finish(None);
                return;
            }
            let Some(flag) = state.gate.permit(ticket) else {
                return;
            };
            state.message(
                tr(
                    state.loc,
                    "正在等待授权并核实公开副本…",
                    "Waiting for authorization and checking the public copy…",
                ),
                false,
            );
            let weak = Rc::downgrade(&state);
            state.coord.spawn_scoped(
                &state.runtime,
                async move { review.apply(flag).await },
                move |result| {
                    if let Some(s) = weak.upgrade().filter(|s| s.ready(ticket)) {
                        s.finish(Some(result.map(|()| undo)));
                    }
                },
            );
        });
        dialog.present(Some(&pane));
    }

    fn pick(self: &Rc<Self>, anchor: &gtk4::Button, ticket: u64) {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some(tr(self.loc, "静态图片", "Still images")));
        for ext in ["png", "jpg", "jpeg", "webp"] {
            filter.add_suffix(ext);
        }
        let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);
        let dialog = gtk4::FileDialog::builder()
            .title(tr(
                self.loc,
                "选择登录背景图片",
                "Choose a sign-in background",
            ))
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let window = anchor
            .root()
            .and_then(|root| root.downcast::<gtk4::Window>().ok());
        let weak = Rc::downgrade(self);
        dialog.open(
            window.as_ref(),
            gtk4::gio::Cancellable::NONE,
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.ready(ticket)) else {
                    return;
                };
                match result {
                    Ok(file) => match file.path() {
                        Some(path) => state.review(ticket, Selection::Picked(path)),
                        None => state.finish(Some(Err(Issue::Source))),
                    },
                    Err(_) => state.finish(None),
                }
            },
        );
    }
}

pub(in crate::domains::appearance::identity_account) fn wire_greeter_wallpaper_sync(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    widgets: &Widgets,
    loc: UiLocale,
) {
    let state = Rc::new(State {
        gate: Gate::default(),
        generation: coord.generation(),
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        library: Arc::new(initial.wallpaper_library.items.clone()),
        pane: widgets.pane.downgrade(),
        buttons: [
            &widgets.sync,
            &widgets.pick,
            &widgets.undo,
            &widgets.refresh,
        ]
        .map(|b| b.downgrade()),
        note: widgets.status.downgrade(),
        project: widgets.projection(runtime.read_only_mode, loc),
    });
    let refresh = state.clone();
    widgets.pane.connect_map(move |_| refresh.refresh(None));
    let hide = state.clone();
    widgets.pane.connect_unmap(move |_| hide.gate.revoke());
    let reload = state.clone();
    widgets.refresh.connect_clicked(move |b| {
        if b.is_sensitive() {
            reload.refresh(None)
        }
    });
    let active = state.clone();
    widgets.sync.connect_clicked(move |b| {
        if let Some(ticket) = active.begin(Some(b)) {
            active.review(ticket, Selection::Active(active.library.clone()));
        }
    });
    let pick = state.clone();
    widgets.pick.connect_clicked(move |b| {
        if let Some(ticket) = pick.begin(Some(b)) {
            pick.pick(b, ticket);
        }
    });
    widgets.undo.connect_clicked(move |b| {
        if let Some(ticket) = state.begin(Some(b)) {
            state.review(ticket, Selection::Undo);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn greeter_policy_delayed_authorization_is_revoked_on_unmap_or_drop() {
        let gate = Gate::default();
        let first = gate.begin().unwrap();
        assert!(gate.begin().is_none());
        let flag = gate.permit(first).unwrap();
        assert!(gate.permit(first).is_none());
        gate.revoke();
        assert!(!flag.load(Ordering::Acquire));
        let second = gate.begin().unwrap();
        assert!(gate.permit(first).is_none());
        let flag = gate.permit(second).unwrap();
        drop(gate);
        assert!(!flag.load(Ordering::Acquire));
    }
}
