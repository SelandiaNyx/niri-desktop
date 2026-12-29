//! Bounded FIFO notification ID / `sync_tag` tracker and `org.freedesktop.Notifications`
//! relay worker.

use std::collections::{HashMap, VecDeque};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::notifications_dbus::{DbusNotificationCommand, NotificationLease};
use crate::state::UiEvent;

pub(super) const MAX_ACTIVE_NOTIFICATION_IDS: usize = 1024;
pub(super) const MAX_SYNC_TAG_ENTRIES: usize = 256;

/// Bounded FIFO tracker that evicts oldest entries instead of wiping the entire active table,
/// and cleans up `sync_tag` mappings whenever a notification is closed.
pub(super) struct NotificationIdTracker {
    next_id: u32,
    active_ids: HashMap<u32, NotificationLease>,
    active_order: VecDeque<u32>,
    sync_tag_ids: HashMap<String, u32>,
    sync_tag_order: VecDeque<String>,
    max_active: usize,
    max_sync_tags: usize,
}

impl NotificationIdTracker {
    pub(super) fn new(max_active: usize, max_sync_tags: usize) -> Self {
        Self {
            next_id: 1,
            active_ids: HashMap::new(),
            active_order: VecDeque::new(),
            sync_tag_ids: HashMap::new(),
            sync_tag_order: VecDeque::new(),
            max_active: max_active.max(1),
            max_sync_tags: max_sync_tags.max(1),
        }
    }

    pub(super) fn assign(&mut self, replaces_id: u32, sync_tag: Option<&str>) -> u32 {
        let assigned = if replaces_id != 0 {
            replaces_id
        } else if let Some(tag) = sync_tag
            && let Some(&prev) = self.sync_tag_ids.get(tag)
            && self.active_ids.get(&prev).is_some_and(NotificationLease::active)
        {
            prev
        } else {
            // Skip IDs already held by active notifications (e.g. after a prior `replaces_id`
            // jumped ahead of `next_id` or after `u32::MAX` wraparound). Bounded by `max_active + 1`
            // iterations so pigeonhole guarantees finding an unused nonzero ID.
            let mut id = self.next_id;
            for _ in 0..=self.max_active {
                if !self.active_ids.contains_key(&id) {
                    break;
                }
                id = id.wrapping_add(1).max(1);
            }
            self.next_id = id.wrapping_add(1).max(1);
            if let Some(tag) = sync_tag {
                self.record_sync_tag(tag, id);
            }
            id
        };
        if let Some(old) = self.active_ids.insert(assigned, NotificationLease::default()) {
            old.retire();
        } else {
            self.active_order.push_back(assigned);
            while self.active_order.len() > self.max_active {
                if let Some(evicted) = self.active_order.pop_front() {
                    if let Some(lease) = self.active_ids.remove(&evicted) {
                        lease.retire();
                    }
                    self.remove_sync_tags_for_id(evicted);
                }
            }
        }
        assigned
    }

    pub(super) fn close(&mut self, id: u32) -> bool {
        if let Some(lease) = self.active_ids.remove(&id) {
            self.active_order.retain(|&entry| entry != id);
            self.remove_sync_tags_for_id(id);
            return lease.retire();
        }
        false
    }

    fn record_sync_tag(&mut self, tag: &str, id: u32) {
        if !self.sync_tag_ids.contains_key(tag) {
            self.sync_tag_order.push_back(tag.to_string());
        }
        self.sync_tag_ids.insert(tag.to_string(), id);
        while self.sync_tag_order.len() > self.max_sync_tags {
            if let Some(old_tag) = self.sync_tag_order.pop_front() {
                self.sync_tag_ids.remove(&old_tag);
            }
        }
    }

    fn remove_sync_tags_for_id(&mut self, id: u32) {
        self.sync_tag_ids.retain(|_, &mut mapped_id| mapped_id != id);
        self.sync_tag_order
            .retain(|tag| self.sync_tag_ids.contains_key(tag));
    }

    #[cfg(test)]
    pub(super) fn active_len(&self) -> usize {
        self.active_ids.len()
    }

    #[cfg(test)]
    pub(super) fn sync_tag_len(&self) -> usize {
        self.sync_tag_ids.len()
    }
}

pub(super) fn spawn_notification_relay(
    mut dbus_notif_rx: mpsc::UnboundedReceiver<DbusNotificationCommand>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) -> JoinHandle<()> {
    let mut tracker = NotificationIdTracker::new(MAX_ACTIVE_NOTIFICATION_IDS, MAX_SYNC_TAG_ENTRIES);
    tokio::spawn(async move {
        while let Some(cmd) = dbus_notif_rx.recv().await {
            match cmd {
                DbusNotificationCommand::Notify { payload, reply_tx } => {
                    // Drop commands whose D-Bus caller already timed out before relay dequeue so
                    // timed-out requests never create ghost notifications or pollute active IDs.
                    if reply_tx.is_closed() {
                        continue;
                    }
                    let assigned = tracker.assign(payload.replaces_id, payload.sync_tag.as_deref());
                    let Some(lease) = tracker.active_ids.get(&assigned).cloned() else { continue };
                    let _ = reply_tx.send(assigned);
                    let _ = ui_tx.send(UiEvent::DbusNotificationArrived {
                        notif: payload,
                        assigned_id: assigned,
                        lease,
                    });
                }
                DbusNotificationCommand::Close { id, reply_tx } => {
                    // Drop commands whose D-Bus caller already timed out before relay dequeue so
                    // timed-out requests never close active notifications unexpectedly.
                    if reply_tx.is_closed() {
                        continue;
                    }
                    let existed = tracker.close(id);
                    let _ = reply_tx.send(existed);
                    if existed {
                        let _ = ui_tx.send(UiEvent::DbusNotificationCloseRequested(id));
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissal_replacement_and_client_close_share_only_one_lifetime() {
        let mut tracker = NotificationIdTracker::new(4, 4);
        let id = tracker.assign(0, Some("media"));
        let old = tracker.active_ids[&id].clone();
        assert_eq!(tracker.assign(0, Some("media")), id);
        assert!(!old.retire());
        let live = tracker.active_ids[&id].clone();
        assert!(live.retire());
        assert!(!tracker.close(id));
        let next = tracker.assign(0, Some("media"));
        assert_ne!(id, next);
        let last = tracker.active_ids[&next].clone();
        assert!(tracker.close(next));
        assert!(!last.retire());
    }
}
