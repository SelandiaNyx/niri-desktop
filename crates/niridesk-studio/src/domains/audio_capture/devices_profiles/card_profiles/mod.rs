//! Domain 4, card "audio-card-profiles". Read only when visible. Native
//! card revisions cover codec changes without a sink rename. Confirmations,
//! reads and writes have one owner across all rows and both input controls.
//! The per-window backend owns undo even if this page is rebuilt.

mod card_row;
mod confirmation;
mod labels_sanitize;
#[cfg(test)]
mod tests;

use gtk4::{glib::WeakRef, prelude::*};
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioSnapshot,
    audio_profiles::{ProfileChange, ProfileIssue, ProfileReview},
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::super::{
    AudioDomainShared, build_icon_pill, build_list_note_row, shared_state::SnapshotFeed,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    set_badge_state,
};
use crate::runtime::StudioRuntime;
use card_row::Choice;
use confirmation::{effect, message};
use labels_sanitize::{advance_generation, is_current_generation, topology_signature};

pub(in crate::domains::audio_capture) use labels_sanitize::format_card_count_badge;
#[cfg(test)]
pub(in crate::domains::audio_capture) use labels_sanitize::localize_card_profile_label;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Reading,
    Confirming,
    Writing,
}

/// Coalesce a burst into at most one more scan. Never let a late completion
/// set the state of a newer read or a remapped page.
#[derive(Default)]
struct Flow {
    generation: Cell<u64>,
    phase: Cell<Option<Phase>>,
    dirty: Cell<bool>,
    revision: Cell<u64>,
}

impl Flow {
    fn enter(&self, phase: Phase, revision: u64) -> u64 {
        self.dirty.set(false);
        self.revision.set(revision);
        self.phase.set(Some(phase));
        advance_generation(&self.generation)
    }

    fn current(&self, ticket: u64, phase: Phase) -> bool {
        is_current_generation(&self.generation, ticket) && self.phase.get() == Some(phase)
    }

    fn stale(&self, revision: u64) -> bool {
        self.dirty.get() || self.revision.get() != revision
    }

    fn hide(&self) {
        self.phase.set(None);
        advance_generation(&self.generation);
    }
}

struct View {
    anchor: WeakRef<gtk4::Box>,
    reload: WeakRef<gtk4::Button>,
    list: WeakRef<gtk4::Box>,
    badge: WeakRef<gtk4::Label>,
    status: WeakRef<gtk4::Label>,
    dialog: RefCell<Option<WeakRef<libadwaita::AlertDialog>>>,
    current: RefCell<Option<ProfileReview>>,
    topology: RefCell<Option<(bool, Vec<String>)>>,
    flow: Flow,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    feed: SnapshotFeed,
    loc: UiLocale,
}

pub(in crate::domains::audio_capture) fn build_card_profiles_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "声卡配置与蓝牙编码器",
            "Audio Card Profiles & Bluetooth Codecs",
        ),
        Some(tr(
            loc,
            "预览每张声卡的输入和输出变化，可切换设备提供的蓝牙与多声道模式。",
            "Review changes to inputs and outputs before switching Bluetooth or surround profiles offered by each card.",
        )),
    );
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-tabular");
    let refresh = build_icon_pill(
        "view-refresh-symbolic",
        "emblem-synchronizing-symbolic",
        tr(
            loc,
            "重新扫描声卡与蓝牙模式",
            "Rescan audio cards and Bluetooth profiles",
        ),
    );
    actions.append(&badge);
    actions.append(&refresh);
    let list = build_list();
    let status = gtk4::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .width_chars(1)
        .visible(false)
        .build();
    status.add_css_class("nd-caption");
    body.append(&status);
    body.append(&list);

    if runtime.read_only_mode {
        set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
        refresh.set_sensitive(false);
        list.append(&build_list_note_row(tr(
            loc,
            "只读预览模式下不扫描声卡。",
            "Audio cards are not queried in read-only preview.",
        )));
        return card;
    }
    let view = Rc::new(View {
        anchor: card.downgrade(),
        reload: refresh.downgrade(),
        list: list.downgrade(),
        badge: badge.downgrade(),
        status: status.downgrade(),
        dialog: RefCell::default(),
        current: RefCell::default(),
        topology: RefCell::default(),
        flow: Flow::default(),
        runtime: runtime.clone(),
        coord: coord.clone(),
        feed: shared.feed(),
        loc,
    });
    let mount = view.clone();
    card.connect_map(move |_| {
        mount.note("");
        mount.flow.phase.set(Some(Phase::Idle));
        mount.refresh();
    });
    let unmount = view.clone();
    card.connect_unmap(move |_| {
        unmount.flow.hide();
        unmount.current.take();
        unmount.invalidate_confirmation();
    });
    let reload = view.clone();
    refresh.connect_clicked(move |_| {
        reload.note("");
        reload.refresh();
    });
    let hook = Rc::downgrade(&view);
    shared.refresh_cards_hook.replace(Some(Rc::new(move || {
        if let Some(view) = hook.upgrade() {
            view.refresh();
        }
    })));
    let listener = Rc::downgrade(&view);
    shared.on_snapshot(Rc::new(move |snapshot: &AudioSnapshot| {
        let Some(view) = listener.upgrade().filter(|v| v.mapped()) else {
            return;
        };
        let next = (snapshot.connected(), topology_signature(snapshot));
        let changed = view.topology.borrow().as_ref() != Some(&next);
        view.topology.replace(Some(next));
        if changed || view.flow.revision.get() != view.revision() {
            view.refresh();
        }
    }));
    card
}

impl View {
    fn mapped(&self) -> bool {
        self.anchor.upgrade().is_some_and(|a| a.is_mapped())
    }
    fn revision(&self) -> u64 {
        self.runtime.audio.profiles.revision()
    }
    fn note(&self, text: &str) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(text);
            status.set_visible(!text.is_empty());
        }
    }
    fn controls(&self, enabled: bool) {
        if let Some(button) = self.reload.upgrade() {
            button.set_sensitive(enabled);
        }
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(enabled);
        }
    }
    fn invalidate_confirmation(&self) {
        if let Some(dialog) = self.dialog.take().and_then(|w| w.upgrade()) {
            dialog.set_response_enabled("apply", false);
            dialog.set_body(message(ProfileIssue::Changed, self.loc));
        }
    }
    fn refresh(self: &Rc<Self>) {
        if !self.mapped() {
            return;
        }
        if self.flow.phase.get() != Some(Phase::Idle) {
            self.flow.dirty.set(true);
            self.invalidate_confirmation();
            return;
        }
        let ticket = self.flow.enter(Phase::Reading, self.revision());
        self.controls(false);
        if let Some(badge) = self.badge.upgrade() {
            set_badge_state(
                &badge,
                BadgeKind::Neutral,
                tr(self.loc, "读取中…", "Reading…"),
            );
        }
        let session = self.runtime.audio.profiles.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { session.read().await },
            move |result| {
                if !view.mapped() || !view.flow.current(ticket, Phase::Reading) {
                    return;
                }
                view.flow.phase.set(Some(Phase::Idle));
                if view.flow.stale(view.revision()) {
                    view.refresh();
                    return;
                }
                view.render(ticket, result);
                view.controls(true);
            },
        );
    }

    fn render(self: &Rc<Self>, ticket: u64, result: Result<ProfileReview, ProfileIssue>) {
        let (Some(badge), Some(list)) = (self.badge.upgrade(), self.list.upgrade()) else {
            return;
        };
        self.current.take();
        clear_box_children(&list);
        let loc = self.loc;
        let review = match result {
            Ok(review) => review,
            Err(issue) => {
                self.note("");
                set_badge_state(&badge, BadgeKind::Warn, tr(loc, "无法读取", "Unavailable"));
                list.append(&build_list_note_row(message(issue, loc)));
                return;
            }
        };
        let (kind, text) = format_card_count_badge(review.status(), loc);
        set_badge_state(&badge, kind, &text);
        if review.undo_expired() {
            self.note(tr(
                loc,
                "设备或配置发生变化，已停用不再适用的撤销操作。",
                "Devices or profiles changed. Undo is disabled for changes that no longer match.",
            ));
        }
        if review.status().cards.is_empty() {
            list.append(&build_list_note_row(tr(
                loc,
                "音频服务没有报告声卡。",
                "The audio service reported no cards.",
            )));
        }
        for card in &review.status().cards {
            let id = card.index;
            let weak = Rc::downgrade(self);
            let propose = Rc::new(move |choice| {
                if let Some(view) = weak.upgrade() {
                    view.propose(ticket, id, choice);
                }
            });
            list.append(&card_row::build(
                card,
                review.can_edit(id),
                review.undo(id).is_some(),
                loc,
                propose,
            ));
        }
        self.current.replace(Some(review));
    }

    fn propose(self: &Rc<Self>, ticket: u64, id: u32, choice: Choice) {
        if !self.mapped() || !self.flow.current(ticket, Phase::Idle) {
            return;
        }
        if self.flow.stale(self.revision()) {
            self.note(message(ProfileIssue::Changed, self.loc));
            self.refresh();
            return;
        }
        let request = {
            let slot = self.current.borrow();
            let Some(review) = slot.as_ref() else {
                return;
            };
            match choice {
                Choice::Switch(name) => review.select(id, &name),
                Choice::Undo => review.undo(id).ok_or(ProfileIssue::Changed),
            }
        };
        let plan = match request {
            Ok(plan) => plan,
            Err(issue) => {
                self.note(message(issue, self.loc));
                self.refresh();
                return;
            }
        };
        let Some(window) = self
            .anchor
            .upgrade()
            .and_then(|a| a.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let dialog = confirmation::dialog(
            plan.card(),
            plan.from_profile(),
            plan.to_profile(),
            plan.is_undo(),
            self.loc,
        );
        self.dialog.replace(Some(dialog.downgrade()));
        self.flow.phase.set(Some(Phase::Confirming));
        self.controls(false);
        let generation = self.coord.generation();
        let view = self.clone();
        dialog.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |answer| {
            if !view.mapped()
                || generation != view.coord.generation()
                || !view.flow.current(ticket, Phase::Confirming)
            {
                return;
            }
            view.dialog.take();
            view.flow.phase.set(Some(Phase::Idle));
            if view.flow.stale(view.revision()) {
                view.note(message(ProfileIssue::Changed, view.loc));
                view.refresh();
            } else if answer == "apply" {
                view.write(plan);
            } else {
                view.controls(true);
            }
        });
    }

    fn write(self: &Rc<Self>, plan: ProfileChange) {
        let ticket = self.flow.enter(Phase::Writing, self.revision());
        self.note(tr(
            self.loc,
            "正在切换并核实声卡模式…",
            "Changing and verifying the profile…",
        ));
        let session = self.runtime.audio.profiles.clone();
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { session.apply(plan).await },
            move |result| {
                if !view.mapped() || !view.flow.current(ticket, Phase::Writing) {
                    return;
                }
                let notice = match result {
                    Ok(applied) => effect(applied, view.loc),
                    Err(issue) => message(issue, view.loc),
                };
                view.note(notice);
                view.coord.toast(notice);
                view.flow.phase.set(Some(Phase::Idle));
                view.refresh();

                // Refresh device controls independently. SnapshotFeed discards
                // older graph revisions, including late volume/mute replies.
                if result.is_ok() || result == Err(ProfileIssue::Unverified) {
                    let audio = view.runtime.audio.clone();
                    let feed = view.feed.clone();
                    view.coord.spawn_scoped(
                        &view.runtime,
                        async move { audio.refresh_snapshot().await },
                        move |updated| {
                            if let Ok(snapshot) = updated {
                                feed.apply(&snapshot);
                            }
                        },
                    );
                }
            },
        );
    }
}
