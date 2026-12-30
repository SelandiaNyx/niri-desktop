//! A stale callback cannot present a review or commit a second command.
//! A dispatched mutation still owns the outcome after navigation. On
//! returning to this card obtain a fresh snapshot before exposing undo.

use super::{Action, Card, Issue, Request, confirm, copy};
use crate::domains::clear_box_children;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_sys::dbus_services::bluez::{self, Change};

impl Card {
    pub(super) fn load(&self) {
        if !self.mapped() {
            return;
        }
        let epoch = self.advance();
        let loc = self.loc;
        self.sensitive(false);
        if self.state.busy.get() {
            self.notice(tr(
                loc,
                "正在核对上一项操作…",
                "Checking the previous action…",
            ));
            return;
        }
        if let Some(rows) = self.rows.upgrade() {
            clear_box_children(&rows);
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_visible(false);
        }
        self.notice(tr(loc, "正在读取蓝牙状态…", "Reading Bluetooth status…"));
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, bluez::catalog(), move |result| {
                if card.current(epoch) {
                    card.render(result);
                }
            });
    }

    fn begin(&self) -> Option<u64> {
        if !self.mapped() || self.state.busy.replace(true) {
            return None;
        }
        self.sensitive(false);
        Some(self.advance())
    }

    pub(super) fn prepare(&self, request: Request, undo: bool) {
        let Some(epoch) = self.begin() else { return };
        self.notice(tr(
            self.loc,
            "正在核对设备和权限…",
            "Checking devices and permissions…",
        ));
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, request.review(), move |result| {
                card.state.busy.set(false);
                if !card.current(epoch) {
                    card.load();
                    return;
                }
                match result {
                    Ok(change) => {
                        card.sensitive(true);
                        card.notice("");
                        card.present(change, undo, epoch);
                    }
                    Err(issue) => {
                        card.state.outcome.set(Some(Err(issue)));
                        card.load();
                    }
                }
            });
    }

    fn present(&self, change: Change, undo: bool, epoch: u64) {
        let Some(parent) = self.refresh.upgrade() else {
            return;
        };
        let (dialog, consent) = confirm::Details::from(change.request()).dialog(self.loc, undo);
        let card = self.clone();
        self.state.prompt.bind(&dialog, move |response| {
            if response == "confirm" && card.current(epoch) && consent.ready() {
                card.commit(change, undo);
            }
        });
        dialog.present(Some(&parent));
    }

    fn commit(&self, change: Change, undo: bool) {
        let Some(epoch) = self.begin() else { return };
        let action = change.request().action();
        if action == Action::Scan {
            self.search(change, epoch);
            return;
        }
        self.notice(if action == Action::Pair {
            tr(
                self.loc,
                "正在配对，请留意系统的配对提示…",
                "Pairing… Check for a system prompt.",
            )
        } else {
            tr(self.loc, "正在应用并核实结果…", "Applying and verifying…")
        });
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, change.apply(), move |result| {
                card.state.busy.set(false);
                let outcome = result.map(|receipt| {
                    let inverse = if undo { None } else { receipt.undo().cloned() };
                    let reversible = receipt.undo().is_some();
                    *card.state.undo.borrow_mut() = inverse;
                    (action, reversible)
                });
                if matches!(outcome, Err(Issue::Unverified)) {
                    card.state.undo.borrow_mut().take();
                }
                card.state.outcome.set(Some(outcome));
                card.load();
            });
    }

    fn search(&self, change: Change, epoch: u64) {
        let (discovery, stop) = match change.discovery() {
            Ok(pair) => pair,
            Err(issue) => {
                self.state.busy.set(false);
                self.state.outcome.set(Some(Err(issue)));
                self.load();
                return;
            }
        };
        *self.state.scan.borrow_mut() = Some(stop);
        if let Some(button) = self.stop.upgrade() {
            button.set_sensitive(true);
            button.set_visible(true);
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_visible(false);
        }
        self.notice(tr(
            self.loc,
            "正在搜索，最多 15 秒…",
            "Discovering nearby devices for up to 15 seconds…",
        ));
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, discovery.run(), move |result| {
                card.state.busy.set(false);
                card.state.scan.borrow_mut().take();
                if let Some(button) = card.stop.upgrade() {
                    button.set_visible(false);
                }
                if !card.current(epoch) {
                    card.load();
                    return;
                }
                match result {
                    Ok(data) => {
                        // Only this exact inventory carries evidence that a
                        // nearby device was observed during our own scan.
                        card.state.outcome.set(Some(Ok((Action::Scan, false))));
                        card.render(Ok(data));
                    }
                    Err(issue) => {
                        card.state.outcome.set(Some(Err(issue)));
                        card.load();
                    }
                }
            });
    }

    pub(super) fn outcome(&self) {
        let message = match self.state.outcome.take() {
            Some(Ok((action, reversible))) => copy::verified(self.loc, action, reversible),
            Some(Err(issue)) => copy::issue(self.loc, issue),
            None => "",
        };
        self.notice(message);
    }
}
