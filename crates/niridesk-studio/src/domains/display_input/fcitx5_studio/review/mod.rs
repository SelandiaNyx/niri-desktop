//! One input card, one immutable read and one outstanding confirmation.
//! Background tasks own data only. UI handles remain weak and a cancelled
//! dialog always releases the generation it belongs to.

mod copy;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::fcitx5_manager::{
    Fcitx5Activity as Activity, Fcitx5Edit as Edit, Fcitx5File as File, Fcitx5History as History,
    Fcitx5Operation as Operation, Fcitx5Problem as Problem, Fcitx5Review as Review,
    Fcitx5Snapshot as Snapshot,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::helpers::RefreshHook;
use super::snapshot_sync::WeakRefreshHook;
use crate::domains::{DomainCoordinator, confirm_action, confirm_destructive, make_pill_button};
use crate::runtime::StudioRuntime;

pub(super) struct Readout {
    snapshot: Result<Snapshot, Problem>,
    pub(super) activity: Activity,
    pub(super) broken: Vec<(File, Problem)>,
    history: Result<History, Problem>,
    progress: Vec<(File, Option<bool>)>,
    mixed: bool,
}

impl Readout {
    pub(super) fn inspect(snapshot: Result<Snapshot, Problem>) -> Self {
        let mut broken = Vec::new();
        let mut activity = Activity::Unknown;
        let mut mixed = false;
        let history = match &snapshot {
            Ok(view) => {
                activity = view.activity();
                for slot in [
                    File::Profile,
                    File::Core,
                    File::ClassicUi,
                    File::Pinyin,
                    File::CloudPinyin,
                    File::Electron,
                    File::Chromium,
                    File::Chrome,
                ] {
                    if let Err(problem) = view.check(slot) {
                        broken.push((slot, problem));
                    }
                }
                mixed = view
                    .flags_managed()
                    .is_ok_and(|flags| flags.contains(&true) && flags.contains(&false));
                view.history()
            }
            Err(e) => Err(*e),
        };
        let progress = snapshot
            .as_ref()
            .map(Snapshot::interrupted_files)
            .unwrap_or_default();
        Self {
            snapshot,
            activity,
            broken,
            history,
            progress,
            mixed,
        }
    }
    pub(super) fn allowed(&self, slot: File) -> bool {
        self.history
            .is_ok_and(|h| !matches!(h, History::Interrupted { .. }))
            && (slot != File::Profile || self.activity == Activity::Stopped)
            && !self.broken.iter().any(|(s, _)| slot == *s)
    }
}

#[derive(Clone)]
pub(super) struct Actions(Rc<Session>);
struct Session {
    runtime: StudioRuntime,
    coordinator: DomainCoordinator,
    loc: UiLocale,
    card: glib::WeakRef<gtk4::Box>,
    info: glib::WeakRef<gtk4::Label>,
    undo: glib::WeakRef<gtk4::Button>,
    keep: glib::WeakRef<gtk4::Button>,
    snapshot: RefCell<Option<Snapshot>>,
    refresh: WeakRefreshHook,
    busy: Rc<Cell<bool>>,
    generation: Cell<u64>,
}

struct Ticket {
    actions: Actions,
    generation: u64,
}
impl Ticket {
    fn alive(&self) -> bool {
        self.actions.0.generation.get() == self.generation
            && self.actions.0.card.upgrade().is_some()
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if self.alive() {
            self.actions.0.busy.set(false);
            if let Some(card) = self.actions.0.card.upgrade() {
                card.set_sensitive(true);
            }
        }
    }
}

enum Intent {
    Save(Edit),
    Undo,
    Recover,
    Keep,
}
impl Intent {
    fn prepare(self, snapshot: &Snapshot) -> Result<Review, Problem> {
        match self {
            Self::Save(edit) => snapshot.review(edit),
            Self::Undo => snapshot.review_undo(),
            Self::Recover => snapshot.review_recovery(false),
            Self::Keep => snapshot.review_recovery(true),
        }
    }
}

pub(super) fn controls(
    body: &gtk4::Box,
    loc: UiLocale,
) -> (gtk4::Label, gtk4::Button, gtk4::Button) {
    let info = gtk4::Label::new(None);
    info.set_xalign(0.0);
    info.set_wrap(true);
    info.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    info.set_width_chars(1);
    info.set_hexpand(true);
    info.add_css_class("dim-label");
    let undo = make_pill_button(tr(loc, "撤销上次更改", "Undo last change"), false);
    let keep = make_pill_button(tr(loc, "保留现状", "Keep current files"), false);
    undo.set_visible(false);
    keep.set_visible(false);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.append(&info);
    row.append(&undo);
    row.append(&keep);
    body.append(&row);
    (info, undo, keep)
}

impl Actions {
    pub(super) fn connect(
        card: &gtk4::Box,
        body: &gtk4::Box,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
        busy: Rc<Cell<bool>>,
        refresh: &RefreshHook,
    ) -> Self {
        let (info, undo, keep) = controls(body, loc);
        let actions = Self(Rc::new(Session {
            runtime: runtime.clone(),
            coordinator: coord.clone(),
            loc,
            card: card.downgrade(),
            info: info.downgrade(),
            undo: undo.downgrade(),
            keep: keep.downgrade(),
            snapshot: RefCell::new(None),
            refresh: Rc::downgrade(refresh),
            busy,
            generation: Cell::new(0),
        }));
        let click = actions.clone();
        undo.connect_clicked(move |_| click.start(Intent::Undo));
        let click = actions.clone();
        keep.connect_clicked(move |_| click.start(Intent::Keep));
        actions
    }

    pub(super) fn invalidate(&self) {
        self.0
            .generation
            .set(self.0.generation.get().wrapping_add(1));
        self.0.snapshot.borrow_mut().take();
    }

    pub(super) fn update(&self, readout: Readout) {
        let session = &self.0;
        if let Some(info) = session.info.upgrade() {
            let text = copy::status(session.loc, &readout);
            info.set_text(&text);
            info.set_visible(!text.is_empty());
        }
        let pending = matches!(readout.history, Ok(History::Interrupted { .. }));
        if let Some(undo) = session.undo.upgrade() {
            undo.set_visible(
                matches!(readout.history, Ok(History::Undo | History::Stale)) || pending,
            );
            undo.set_sensitive(
                !session.runtime.read_only_mode
                    && matches!(
                        readout.history,
                        Ok(History::Undo
                            | History::Interrupted {
                                conflict: false,
                                ..
                            })
                    ),
            );
            undo.set_label(if pending {
                tr(session.loc, "恢复原文件", "Recover originals")
            } else {
                tr(session.loc, "撤销上次更改", "Undo last change")
            });
        }
        if let Some(keep) = session.keep.upgrade() {
            keep.set_visible(pending);
            keep.set_sensitive(!session.runtime.read_only_mode);
        }
        *session.snapshot.borrow_mut() = readout.snapshot.ok();
    }

    pub(super) fn save(&self, edit: Edit) {
        self.start(Intent::Save(edit));
    }
    pub(super) fn generation(&self) -> u64 {
        self.0.generation.get()
    }

    fn reserve(&self) -> Option<Ticket> {
        let session = &self.0;
        if session.runtime.read_only_mode || session.busy.get() {
            return None;
        }
        let card = session.card.upgrade()?;
        session.busy.set(true);
        card.set_sensitive(false);
        Some(Ticket {
            actions: self.clone(),
            generation: self.generation(),
        })
    }

    pub(super) fn install(&self, button: &gtk4::Button, preset: niridesk_sys::Fcitx5BundlePreset) {
        let Some(ticket) = self.reserve() else { return };
        let check = self.clone();
        let expected = ticket.generation;
        let refresh = self.0.refresh.clone();
        crate::domains::packages_security::review_install(
            button,
            &self.0.runtime,
            &self.0.coordinator,
            self.0.loc,
            preset.preview_install(),
            move || check.generation() == expected && check.0.card.upgrade().is_some(),
            move || {
                drop(ticket);
                let load = refresh.upgrade().and_then(|slot| slot.borrow().clone());
                if let Some(load) = load {
                    load();
                }
            },
        );
    }

    fn start(&self, intent: Intent) {
        let session = &self.0;
        let Some(snapshot) = session.snapshot.borrow().clone() else {
            return;
        };
        let Some(ticket) = self.reserve() else { return };
        let loc = session.loc;
        let actions = self.clone();
        session.coordinator.spawn_scoped(
            &session.runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    let intent = if matches!(intent, Intent::Undo)
                        && matches!(snapshot.history(), Ok(History::Interrupted { .. }))
                    {
                        Intent::Recover
                    } else {
                        intent
                    };
                    let review = intent.prepare(&snapshot)?;
                    let recipient = review.cloud_recipient()?;
                    let body = copy::summary(loc, &review, recipient);
                    Ok((review, recipient, body))
                })
                .await
                .unwrap_or(Err(Problem::Unreadable))
            },
            move |result| {
                if !ticket.alive() {
                    return;
                }
                match result {
                    Err(error) => actions.0.coordinator.toast(copy::problem(loc, error)),
                    Ok((review, recipient, body)) => {
                        if review.operation() == Operation::Save && review.files().len() == 0 {
                            actions.0.coordinator.toast(tr(
                                loc,
                                "设置没有变化。",
                                "No settings changed.",
                            ));
                            return;
                        }
                        let Some(parent) = actions.0.card.upgrade() else {
                            return;
                        };
                        let operation = review.operation();
                        let (title, accept) = copy::prompt(loc, operation, recipient.is_some());
                        let confirm = move || actions.apply(ticket, review, recipient);
                        if operation == Operation::Keep || recipient.is_some() {
                            confirm_destructive(Some(&parent), title, &body, accept, confirm);
                        } else {
                            confirm_action(Some(&parent), title, &body, accept, confirm);
                        }
                    }
                }
            },
        );
    }

    fn apply(&self, ticket: Ticket, review: Review, recipient: Option<&'static str>) {
        if !ticket.alive() {
            return;
        }
        let session = &self.0;
        let actions = self.clone();
        let operation = review.operation();
        session.coordinator.spawn_scoped(
            &session.runtime,
            async move { review.apply(recipient).await },
            move |result| {
                if !ticket.alive() {
                    return;
                }
                let session = &actions.0;
                let message = match result {
                    Ok(reload) => copy::completion(session.loc, operation, reload),
                    Err(problem) => copy::problem(session.loc, problem),
                };
                session.coordinator.toast(message);
                drop(ticket);
                let refresh = session
                    .refresh
                    .upgrade()
                    .and_then(|slot| slot.borrow().clone());
                if let Some(refresh) = refresh {
                    refresh();
                }
            },
        );
    }
}
