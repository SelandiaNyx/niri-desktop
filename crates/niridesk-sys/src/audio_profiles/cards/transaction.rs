//! Serialize reviewed per-card profile changes against the same Pulse
//! connection. There is no native compare-and-set. Recheck immediately before
//! one write, verify the actual result, and never replay or auto-restore it.

use super::review::{
    CardIdentity, Catalog, ProfileChange, ProfileEffect, ProfileIssue, ProfileReview,
};
use super::types::{AudioCardInfo, AudioCardProfileInfo};
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

pub(crate) trait ProfileBackend {
    fn inspect(&self) -> Result<Catalog, ProfileIssue>;
    fn write(&self, index: u32, target: &str) -> Result<(), ProfileIssue>;
    fn settle(&self);
}

struct Receipt {
    server: [(u64, u64); 3],
    key: CardIdentity,
    after: AudioCardInfo,
    restore: String,
}

impl Receipt {
    fn matches(&self, now: &Catalog) -> bool {
        let index = self.after.index;
        self.server == now.server
            && now.keys.get(&index) == Some(&self.key)
            && now.card(index) == Some(&self.after)
    }
}

/// Keep only one undo per current card, never a history of device names on disk.
/// Dropping the window drops all receipts. A mismatching scan consumes stale
/// receipts so later ABA changes cannot silently bring them back.
#[derive(Default)]
pub(super) struct History {
    current: Weak<Catalog>,
    receipts: BTreeMap<u32, Receipt>,
    expired: bool,
}

impl History {
    pub(super) fn review(&mut self, now: Catalog) -> ProfileReview {
        let before = self.receipts.len();
        self.receipts.retain(|_, receipt| receipt.matches(&now));
        let expired = std::mem::take(&mut self.expired) || before != self.receipts.len();
        let undo = self
            .receipts
            .iter()
            .map(|(id, receipt)| (*id, receipt.restore.clone()))
            .collect();
        let view = Arc::new(now);
        self.current = Arc::downgrade(&view);
        ProfileReview {
            view,
            undo,
            expired,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.current = Weak::new();
    }

    pub(super) fn authorizes(&self, change: &ProfileChange) -> bool {
        self.current.ptr_eq(&Arc::downgrade(&change.view))
    }

    fn forget(&mut self, index: u32) {
        self.expired |= self.receipts.remove(&index).is_some();
    }

    pub(super) fn apply(
        &mut self,
        backend: &impl ProfileBackend,
        change: &ProfileChange,
        still_requested: impl FnOnce() -> bool,
    ) -> Result<ProfileEffect, ProfileIssue> {
        if !self.authorizes(change) {
            return Err(ProfileIssue::Changed);
        }
        // Consume the proposal, including on failure. Another attempt always
        // needs an explicit fresh review, never a queued duplicate write.
        self.invalidate();
        let index = change.card().index;
        let before = backend.inspect()?;
        if !change.same_device(&before)
            || before.card(index) != Some(change.card())
            || (change.is_undo()
                && !self.receipts.get(&index).is_some_and(|undo| {
                    undo.matches(&before) && undo.restore == change.to_profile().name
                }))
        {
            self.forget(index);
            return Err(ProfileIssue::Changed);
        }

        if !still_requested() {
            return Err(ProfileIssue::Changed);
        }
        let ack = backend.write(index, &change.to_profile().name);
        // A negative ACK may mean a timeout after a write. Only describe a
        // rejection as unchanged when the server positively rejected it and
        // the original device and profile are still present.
        for attempt in 0..3 {
            if attempt > 0 {
                backend.settle();
            }
            let Ok(after) = backend.inspect() else {
                break;
            };
            if !change.same_device(&after) {
                break;
            }
            let Some(card) = after.card(index) else {
                break;
            };
            if card == change.card() {
                if ack == Err(ProfileIssue::Rejected) {
                    return Err(ProfileIssue::Rejected);
                }
                if ack.is_err() {
                    break;
                }
                continue;
            }

            // No other profile or device may stand in for the one the
            // user approved, even if its localized label is identical.
            if ack.is_err()
                || !card
                    .active_profile_info()
                    .is_some_and(|p| same_profile(p, change.to_profile()))
            {
                break;
            }
            self.receipts.remove(&index);
            if change.is_undo() {
                return Ok(ProfileEffect::Restored);
            }
            if !card
                .profiles
                .iter()
                .any(|p| p.available && !p.active && same_profile(p, change.from_profile()))
            {
                return Ok(ProfileEffect::SwitchedWithoutUndo);
            }
            let Some(key) = after.keys.get(&index) else {
                return Ok(ProfileEffect::SwitchedWithoutUndo);
            };
            self.receipts.insert(
                index,
                Receipt {
                    server: after.server,
                    key: key.clone(),
                    after: card.clone(),
                    restore: change.from_profile().name.clone(),
                },
            );
            return Ok(ProfileEffect::Switched);
        }
        self.forget(index);
        Err(ProfileIssue::Unverified)
    }
}

/// Priority, availability and active bits may change with topology. The
/// reviewed technical identity and endpoint counts must remain intact.
fn same_profile(a: &AudioCardProfileInfo, b: &AudioCardProfileInfo) -> bool {
    a.name == b.name
        && a.sinks == b.sinks
        && a.sources == b.sources
        && a.description == b.description
        && a.bluetooth_codec == b.bluetooth_codec
}
