//! Wi-Fi card generation, live snapshots and the latest verified inverse.
//! Mapping only reads cached objects. Explicit actions are reviewed on a
//! worker and committed only while the same mapped visit is still current.
//! No GTK closure stores credentials or keeps its own widgets alive.

mod feedback;
mod selection;
#[cfg(test)]
mod tests;

use self::feedback::{Done, read_failure};
use super::{
    super::NetSyncHooks,
    helpers::clear_list_after,
    list_builders::{WifiErrorKind, format_wifi_error, present_review, rebuild_wifi_list},
    prompt::Prompt,
    saved_profiles::issue,
    wifi_card::{WeakWifiWidgets, sanitize_nm_error_text},
};
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NetworkStatus,
    net_advanced::profiles::{
        Issue,
        wifi::{
            self, Catalog, Hotspot, Join, Leave, Passphrase, Radio, RadioChange, RadioReceipt,
            Review, Temporary,
        },
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) enum Proposal {
    Power(RadioChange),
    Join(Box<Join>),
    Leave(Box<Leave>),
}

#[derive(Clone)]
enum Undo {
    Power(RadioReceipt),
    Temporary(Box<Temporary>),
}

#[derive(Default)]
struct State {
    prompt: Prompt,
    epoch: Cell<u64>,
    busy: Cell<bool>,
    rendering: Cell<bool>,
    data: RefCell<Option<Catalog>>,
    undo: RefCell<Option<Undo>>,
    outcome: Cell<Option<Result<Done, Issue>>>,
    operation: Cell<Option<WifiErrorKind>>,
}

impl State {
    fn track_visit(self: &Rc<Self>, owner: &gtk4::Button) {
        let visit = self.clone();
        owner.connect_unmap(move |_| {
            visit.advance();
        });
    }

    fn advance(&self) -> u64 {
        let token = self.epoch.get().wrapping_add(1);
        self.epoch.set(token);
        self.prompt.withdraw();
        token
    }
}

#[derive(Clone)]
pub(super) struct WirelessCard {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    hooks: NetSyncHooks,
    widgets: WeakWifiWidgets,
    state: Rc<State>,
    pub loc: UiLocale,
}

impl WirelessCard {
    pub(super) fn wire(
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        hooks: &NetSyncHooks,
        widgets: WeakWifiWidgets,
        refresh: &gtk4::Button,
        initial: Option<&NetworkStatus>,
        loc: UiLocale,
    ) {
        let card = Self {
            runtime: runtime.clone(),
            coord: coord.clone(),
            hooks: hooks.clone(),
            loc,
            widgets,
            state: Rc::default(),
        };
        card.widgets.status(initial, None, loc);
        card.widgets.lock(true);
        if runtime.read_only_mode {
            card.notice(tr(
                loc,
                "预览不会读取热点或更改无线网络。",
                "Preview does not read access points or change Wi-Fi.",
            ));
            return;
        }
        let w = &card.widgets;
        if let Some(toggle) = w.wifi_switch.upgrade() {
            let view = card.clone();
            toggle.connect_state_set(move |sw, want| {
                if view.state.rendering.get() {
                    return glib::Propagation::Proceed;
                }
                let radio = view.radio();
                let actual = radio.as_ref().is_some_and(Radio::enabled);
                view.set_switch(actual);
                if want != actual
                    && sw.is_sensitive()
                    && let Some(radio) = radio
                {
                    view.power(radio, false);
                }
                glib::Propagation::Stop
            });
        }
        if let Some(disconnect) = w.disconnect_btn.upgrade() {
            let view = card.clone();
            disconnect.connect_clicked(move |_| {
                if let Some(selected) = view.active() {
                    view.review(selected);
                }
            });
        }
        if let Some(scan) = w.scan.upgrade() {
            let view = card.clone();
            scan.connect_clicked(move |_| view.scan());
        }
        if let Some(undo) = w.undo.upgrade() {
            let view = card.clone();
            undo.connect_clicked(move |_| view.undo());
        }
        card.state.track_visit(refresh);
        let run: Rc<dyn Fn()> = Rc::new(move || card.refresh());
        *hooks.refresh_wifi.borrow_mut() = Some(Rc::downgrade(&run));
        let visit = run.clone();
        refresh.connect_map(move |_| visit());
        refresh.connect_clicked(move |_| run());
    }

    fn notice(&self, text: &str) {
        if let Some(lbl) = self.widgets.feedback_lbl.upgrade() {
            lbl.set_text(text);
        }
    }

    fn radio(&self) -> Option<Radio> {
        self.state.data.borrow().as_ref().map(|d| d.radio.clone())
    }

    fn active(&self) -> Option<Hotspot> {
        let data = self.state.data.borrow();
        selection::target(data.as_ref()?).ok().flatten().cloned()
    }

    fn set_switch(&self, on: bool) {
        if let Some(toggle) = self.widgets.wifi_switch.upgrade() {
            self.state.rendering.set(true);
            toggle.set_active(on);
            toggle.set_state(on);
            self.state.rendering.set(false);
        }
    }

    fn start(&self, msg: &str) -> Option<u64> {
        if self.runtime.read_only_mode || !self.widgets.mapped() || self.state.busy.replace(true) {
            return None;
        }
        let token = self.state.advance();
        self.widgets.lock(true);
        self.notice(msg);
        Some(token)
    }

    pub(super) fn current(&self, token: u64) -> bool {
        !self.runtime.read_only_mode
            && !self.state.busy.get()
            && self.widgets.mapped()
            && self.state.epoch.get() == token
    }

    fn ready(&self, token: u64) -> bool {
        self.state.busy.set(false);
        if !self.current(token) {
            if self.widgets.mapped() {
                self.refresh();
            }
            return false;
        }
        self.widgets.lock(false);
        true
    }

    fn refresh(&self) {
        let Some(ticket) = self.start(tr(
            self.loc,
            "正在读取网络缓存…",
            "Reading cached networks…",
        )) else {
            return;
        };
        let view = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, wifi::catalog(), move |result| {
                if !view.ready(ticket) {
                    return;
                }
                match result {
                    Ok(data) => {
                        *view.state.data.borrow_mut() = Some(data);
                        view.render();
                    }
                    Err(why) => {
                        view.state.data.borrow_mut().take();
                        view.widgets.status(None, None, view.loc);
                        if let Some(list) = view.widgets.conn_list.upgrade() {
                            clear_list_after(&list, 2);
                            list.set_sensitive(false);
                        }
                        // Preserve a dispatched-but-unverified result.
                        // Losing the next cache read must never imply the
                        // preceding operation failed or is safe to retry.
                        view.state.operation.set(None);
                        let reason = read_failure(view.state.outcome.take(), why);
                        view.notice(issue(view.loc, reason));
                    }
                }
            });
    }

    fn render(&self) {
        let state = self.state.data.borrow();
        let Some(data) = state.as_ref() else {
            return;
        };
        let w = &self.widgets;
        let loc = self.loc;
        w.status(
            Some(&data.status),
            (!data.incomplete).then_some(data.hotspots.len()),
            loc,
        );
        self.set_switch(data.radio.enabled());
        if let Some(t) = w.wifi_switch.upgrade() {
            let problem = data.radio.toggle_restriction();
            t.set_sensitive(problem.is_none());
            t.set_tooltip_text(Some(problem.map_or(
                tr(loc, "审阅全部无线网卡的开关", "Review all Wi-Fi radios"),
                |e| issue(loc, e),
            )));
        }
        if let Some(scan) = w.scan.upgrade() {
            scan.set_sensitive(data.radio.enabled() && data.radio.restriction().is_none());
        }
        if let Some(btn) = w.disconnect_btn.upgrade() {
            selection::disconnect_button(&btn, selection::target(data).map(|v| v.is_some()), loc);
        }
        let can_undo = match self.state.undo.borrow().as_ref() {
            Some(Undo::Power(r)) => r.can_undo(&data.radio),
            Some(Undo::Temporary(t)) => {
                !data.incomplete && data.hotspots.iter().any(|row| t.can_undo(row))
            }
            None => false,
        };
        if let Some(btn) = w.undo.upgrade() {
            btn.set_sensitive(can_undo);
        }
        if let Some(list) = w.conn_list.upgrade() {
            rebuild_wifi_list(&list, data, self.clone());
        }
        let result = self.state.outcome.take();
        // Only classify verified failures. In particular, a timeout after
        // dispatch must keep the uncertainty message, never imply rollback.
        if let (Some(kind), Some(Err(why @ (Issue::Failed | Issue::BadPassphrase)))) =
            (self.state.operation.take(), result)
        {
            self.notice(&format_wifi_error(issue(loc, why), kind, loc));
            return;
        }
        let message = match result {
            Some(Err(why)) => issue(loc, why),
            Some(Ok(Done::Joined)) if !can_undo => issue(loc, Issue::Changed),
            Some(Ok(Done::Radio(on))) if data.radio.enabled() != on => issue(loc, Issue::Changed),
            Some(Ok(Done::Scanned)) if data.incomplete => issue(loc, Issue::Incomplete),
            Some(Ok(done)) => done.text(loc),
            _ if data.incomplete => issue(loc, Issue::Incomplete),
            _ => data.radio.restriction().map_or(
                tr(
                    loc,
                    "选择接入点后，先核对是否已有配置。",
                    "Choose an access point to check for an existing profile.",
                ),
                |e| issue(loc, e),
            ),
        };
        self.notice(&sanitize_nm_error_text(message));
    }

    fn scan(&self) {
        let Some(radio) = self.radio() else {
            return;
        };
        let Some(ticket) = self.start(tr(
            self.loc,
            "正在等待扫描结果…",
            "Waiting for a completed scan…",
        )) else {
            return;
        };
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move { radio.scan().await },
            move |result| {
                view.state.outcome.set(Some(result.map(|()| Done::Scanned)));
                if view.ready(ticket) {
                    view.refresh();
                }
            },
        );
    }

    pub(super) fn review(&self, hotspot: Hotspot) {
        self.prepare(
            async move { hotspot.review().await.map(Next::Network) },
            false,
        );
    }

    fn power(&self, radio: Radio, undo: bool) {
        self.prepare(async move { radio.review().await.map(Next::Radio) }, undo);
    }

    fn undo(&self) {
        let undo = self.state.undo.borrow().clone();
        match (undo, self.radio()) {
            (Some(Undo::Power(old)), Some(radio)) => {
                self.prepare(
                    async move { old.review_undo(&radio).await.map(Next::Radio) },
                    true,
                );
            }
            (Some(Undo::Temporary(old)), _) => {
                self.prepare(
                    async move {
                        old.review_undo()
                            .await
                            .map(|leave| Next::Network(Review::Leave(Box::new(leave))))
                    },
                    true,
                );
            }
            _ => {}
        }
    }

    fn prepare(
        &self,
        task: impl Future<Output = Result<Next, Issue>> + Send + 'static,
        undo: bool,
    ) {
        let Some(ticket) = self.start(tr(
            self.loc,
            "正在核对网络和权限…",
            "Checking the network and permissions…",
        )) else {
            return;
        };
        let view = self.clone();
        self.coord.spawn_scoped(&self.runtime, task, move |result| {
            if !view.ready(ticket) {
                return;
            }
            let proposal = match result {
                Ok(Next::Radio(plan)) => Proposal::Power(plan),
                Ok(Next::Network(Review::Fresh(join))) => Proposal::Join(join),
                Ok(Next::Network(Review::Leave(leave))) => Proposal::Leave(leave),
                Ok(Next::Network(Review::Saved(plan))) => {
                    let outcome = if view.hooks.profiles.review_hotspot(*plan) {
                        Ok(Done::SavedReview)
                    } else {
                        Err(Issue::Busy)
                    };
                    view.state.outcome.set(Some(outcome));
                    view.render();
                    return;
                }
                Err(reason) => {
                    view.state.outcome.set(Some(Err(reason)));
                    view.refresh();
                    return;
                }
            };
            view.render();
            if let Some(parent) = view.widgets.refresh.upgrade() {
                present_review(&parent, &view, &view.state.prompt, ticket, proposal, undo);
            }
        });
    }

    pub(super) fn bad_secret(&self) {
        self.notice(issue(self.loc, Issue::BadPassphrase));
    }

    pub(super) fn commit(&self, proposal: Proposal, pass: Option<Passphrase>, undo: bool) {
        let Some(ticket) = self.start(tr(
            self.loc,
            "正在应用并核实网络状态…",
            "Applying and checking network state…",
        )) else {
            return;
        };
        let operation = match &proposal {
            Proposal::Power(_) => None,
            Proposal::Leave(_) => Some(WifiErrorKind::Disconnect),
            Proposal::Join(join) if join.requires_passphrase() => Some(WifiErrorKind::PskConnect),
            Proposal::Join(_) => Some(WifiErrorKind::OpenConnect),
        };
        let view = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                match proposal {
                    Proposal::Power(plan) => plan
                        .apply()
                        .await
                        .map(|r| (Done::Radio(r.enabled()), Some(Undo::Power(r)))),
                    Proposal::Join(join) => join
                        .apply(pass)
                        .await
                        .map(|r| (Done::Joined, Some(Undo::Temporary(Box::new(r))))),
                    Proposal::Leave(leave) => leave.apply().await.map(|()| (Done::Left, None)),
                }
            },
            move |result| {
                let outcome = result.map(|(done, record)| {
                    *view.state.undo.borrow_mut() = if undo { None } else { record };
                    done
                });
                view.state.operation.set(operation);
                view.state.outcome.set(Some(outcome));
                if view.ready(ticket) {
                    view.refresh();
                }
                view.hooks.trigger_profiles();
                view.hooks.trigger_interfaces();
                view.hooks.trigger_vpn();
            },
        );
    }
}

enum Next {
    Radio(RadioChange),
    Network(Review),
}
