//! One selected revision, one confirmation and one read-back. A visit or
//! operation change invalidates pending dialogs. A dispatched commit still
//! updates the shared undo record if its originating card becomes hidden.
//! All NM operations run on the background runtime.

use super::{Card, confirm::Details, format};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_sys::net_advanced::profiles::{Action, Change, Profile, Receipt};

enum Request {
    Change(Profile, Action),
    Undo(Receipt),
}

#[derive(Clone, Copy)]
struct Ticket {
    epoch: u64,
    revision: u64,
}

impl Ticket {
    fn current(self, card: &Card) -> bool {
        !card.runtime.read_only_mode
            && card.mapped()
            && card.epoch.get() == self.epoch
            && card.hooks.profiles.revision.get() == self.revision
    }
}

impl Card {
    /// A Wi-Fi row can carry an already selected saved profile and AP.
    /// Reuse this exact dialog and receipt, never a second lookup by name.
    pub(super) fn review_hotspot(&self, plan: Change) -> bool {
        if !plan.profile().is_physical() || plan.wireless_target().is_none() {
            return false;
        }
        let Some(ticket) = self.begin() else {
            return false;
        };
        self.hooks.profiles.busy.set(false);
        self.set_sensitive(true);
        self.present(ticket, plan, false);
        true
    }
    fn begin(&self) -> Option<Ticket> {
        let history = &self.hooks.profiles;
        if !self.mapped() || self.runtime.read_only_mode || history.busy.replace(true) {
            return None;
        }
        history.revision.set(history.revision.get().wrapping_add(1));
        self.set_sensitive(false);
        Some(Ticket {
            epoch: self.advance(),
            revision: history.revision.get(),
        })
    }

    pub(super) fn request(&self, profile: Profile, action: Action) {
        if let Some(why) = profile.restriction(action) {
            self.notice(format::issue(self.loc, why));
            return;
        }
        self.prepare(Request::Change(profile, action));
    }

    pub(super) fn undo(&self) {
        if !self.can_undo.get() {
            return;
        }
        let history = self.hooks.profiles.undo.borrow().clone();
        if let Some(previous) = history {
            self.prepare(Request::Undo(previous));
        }
    }

    fn refresh_cards(&self) {
        self.hooks.trigger_profiles();
        self.hooks.trigger_vpn();
    }

    fn prepare(&self, request: Request) {
        let Some(ticket) = self.begin() else { return };
        let undo = matches!(request, Request::Undo(_));
        let loc = self.loc;
        self.notice(tr(
            loc,
            "正在核对连接和权限…",
            "Checking the connection and permissions…",
        ));
        let card = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                match request {
                    Request::Change(profile, action) => profile.review(action).await,
                    Request::Undo(receipt) => receipt.review_undo().await,
                }
            },
            move |result| {
                card.hooks.profiles.busy.set(false);
                if !ticket.current(&card) {
                    card.refresh_cards();
                    return;
                }
                card.set_sensitive(true);
                match result {
                    Ok(plan) => {
                        card.notice("");
                        card.present(ticket, plan, undo)
                    }
                    Err(why) => {
                        card.hooks.profiles.outcome.set(Some(Err(why)));
                        card.refresh_cards();
                    }
                }
            },
        );
    }

    fn present(&self, ticket: Ticket, plan: Change, undo: bool) {
        let Some(parent) = self.refresh.upgrade() else {
            return;
        };
        let (dialog, consent) = Details::from(&plan).dialog(self.loc, undo);
        let view = self.clone();
        self.prompt.bind(&dialog, None, move |response| {
            let mut change = plan;
            if response == "confirm" && ticket.current(&view) && consent.accept(&mut change) {
                view.commit(change, undo);
            }
        });
        dialog.present(Some(&parent));
    }

    fn commit(&self, change: Change, undo: bool) {
        let Some(_ticket) = self.begin() else { return };
        let loc = self.loc;
        self.notice(tr(loc, "正在应用并核实结果…", "Applying and verifying…"));
        let action = change.action();
        let card = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { change.apply().await },
            move |result| {
                let history = &card.hooks.profiles;
                history.busy.set(false);
                let outcome = match result {
                    Ok(receipt) => {
                        let updated = receipt.revision_changed_on_connect();
                        *history.undo.borrow_mut() = (!undo).then_some(receipt);
                        Ok((action, updated))
                    }
                    Err(why) => Err(why),
                };
                // Show the result on whichever card is currently visible,
                // without applying an old snapshot to the new visit.
                history.outcome.set(Some(outcome));
                card.refresh_cards();
                if !matches!(action, Action::Automatic(_)) {
                    card.hooks.trigger_interfaces();
                    card.hooks.trigger_wifi();
                }
            },
        );
    }
}
