//! Bind each row to its visit and one opaque request. Invalidate the
//! previous snapshot before any write. Leaving the card withdraws the
//! review. A dispatched change keeps its receipt but never reloads a
//! hidden card or presents a delayed dialog on the next visit.

use super::*;
use libadwaita::prelude::*;

impl Card {
    fn start(&self, epoch: u64) -> bool {
        if !self.current(epoch) || self.state.busy.replace(true) {
            return false;
        }
        self.sensitive();
        true
    }

    fn finish(&self, epoch: u64) -> bool {
        self.state.busy.set(false);
        if self.current(epoch) {
            self.sensitive();
            true
        } else {
            if self.current(self.state.epoch.get()) {
                self.idle();
            }
            false
        }
    }

    pub(super) fn load(&self) {
        if !self.start(self.state.epoch.get()) {
            return;
        }
        let epoch = self.reset();
        let loc = self.loc;
        self.status(BadgeKind::Neutral, tr(loc, "读取中", "Loading"));
        self.notice(tr(
            loc,
            "正在读取本机打印队列…",
            "Loading local print queues…",
        ));
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, probe_cups_snapshot(), move |result| {
                if !card.finish(epoch) {
                    return;
                }
                let outcome = card.state.outcome.take().unwrap_or_default();
                card.notice(outcome);
                match result {
                    Ok(data) => card.render(&data, epoch),
                    Err(why) => {
                        card.status(BadgeKind::Warn, tr(loc, "不可用", "Unavailable"));
                        if let Some(rows) = card.rows.upgrade() {
                            rows.append(&caption(copy::issue(loc, why)));
                        }
                    }
                }
            });
    }

    pub(super) fn review(&self, request: PrintRequest, undo: bool, epoch: u64) {
        if !self.start(epoch) {
            return;
        }
        self.notice(tr(
            self.loc,
            "正在核对目标和状态…",
            "Checking the target and its state…",
        ));
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, request.review(), move |result| {
                if !card.finish(epoch) {
                    return;
                }
                match result {
                    Err(why) => {
                        card.state.outcome.set(Some(copy::issue(card.loc, why)));
                        card.load();
                    }
                    Ok(change) => {
                        card.notice("");
                        card.present(change, undo, epoch);
                    }
                }
            });
    }

    fn present(&self, review: PrintReview, undo: bool, epoch: u64) {
        let Some(parent) = self.refresh.upgrade() else {
            return;
        };
        let (dialog, consent) = confirm::Details::from(review.request()).dialog(self.loc, undo);
        let card = self.clone();
        self.state.prompt.bind(&dialog, move |response| {
            if response == "confirm" && consent.ready() && card.current(epoch) {
                card.apply(review, undo, epoch);
            }
        });
        dialog.present(Some(&parent));
    }

    fn apply(&self, review: PrintReview, undo: bool, epoch: u64) {
        if !self.start(epoch) {
            return;
        }
        let epoch = self.reset();
        let action = review.request().action();
        self.status(BadgeKind::Neutral, tr(self.loc, "核对中", "Checking"));
        self.notice(if action.is_some() {
            tr(
                self.loc,
                "正在申请系统授权并核实队列…",
                "Requesting system authorization and checking the queue…",
            )
        } else {
            tr(
                self.loc,
                "正在核对本人作业的取消结果…",
                "Verifying cancellation of your job…",
            )
        });
        let card = self.clone();
        self.coord
            .spawn_scoped(&self.runtime, review.apply(), move |result| {
                let message = match result {
                    Ok(receipt) => {
                        // An undo consumes its single slot. Cancelling a job
                        // cannot create an inverse or resurrect a document.
                        if action.is_some() {
                            *card.state.undo.borrow_mut() =
                                if undo { None } else { receipt.undo() };
                        }
                        copy::verified(card.loc, action, undo, card.state.undo.borrow().is_some())
                    }
                    Err(why) => {
                        if action.is_some()
                            && matches!(why, PrintError::Service(CupsIssue::Unverified))
                        {
                            card.state.undo.borrow_mut().take();
                        }
                        copy::issue(card.loc, why)
                    }
                };
                card.state.outcome.set(Some(message));
                if card.finish(epoch) {
                    card.load();
                }
            });
    }
}
