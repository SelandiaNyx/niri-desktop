//! Bounded in-memory registry and shared state for `StatusNotifierWatcher`.
//!
//! Enforces global item, per-owner item, host count, and host ID character/length limits
//! to prevent D-Bus registration DoS and bidi/control-char spoofing.
//! Pure mutation and validation helpers on [`WatcherRegistry`] run synchronously without a bus.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, broadcast, watch};
use zbus::Connection;
use zbus::message::Header;

use super::super::icon_decode::{SniServiceAddress, parse_sni_service_registration};
use super::super::is_disallowed_control_or_bidi;
use super::dbus_ifaces::{
    emit_watcher_host_registered, emit_watcher_item_registered, emit_watcher_item_unregistered,
};
use super::ownership;

pub(super) const MAX_WATCHER_ITEMS: usize = 128;
pub(super) const MAX_ITEMS_PER_OWNER: usize = 32;
pub(super) const MAX_WATCHER_HOSTS: usize = 64;
pub(super) const MAX_HOST_ID_BYTES: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SniWatcherEvent {
    ItemRegistered(String),
    ItemUnregistered(String),
    HostRegistered(String),
}

/// Capacity or validation error returned by [`WatcherRegistry`] mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RegistryLimitError {
    GlobalItems,
    OwnerItems,
    Hosts,
    InvalidHostId(&'static str),
}

impl fmt::Display for RegistryLimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GlobalItems => write!(f, "SNI global item limit ({MAX_WATCHER_ITEMS}) exceeded"),
            Self::OwnerItems => write!(f, "SNI per-owner limit ({MAX_ITEMS_PER_OWNER}) exceeded"),
            Self::Hosts => write!(f, "SNI host limit ({MAX_WATCHER_HOSTS}) exceeded"),
            Self::InvalidHostId(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RegistryLimitError {}

#[derive(Default)]
pub(super) struct WatcherRegistry {
    /// Ordered list of active items preserving registration order.
    pub(super) items: Vec<SniServiceAddress>,
    /// Additional external hosts (`niridesk-shell` itself is always a built-in host).
    pub(super) hosts: HashSet<String>,
    pending: ownership::Pending,
}

impl WatcherRegistry {
    /// Return a snapshot of registered item IDs preserving insertion order.
    pub(super) fn registered_ids(&self) -> Vec<String> {
        self.items
            .iter()
            .map(|item| item.registered_id.clone())
            .collect()
    }

    /// Validate a caller-supplied host identifier against control, NUL, Bidi, and byte caps.
    ///
    /// Control/NUL/Bidi characters are checked before trimming so trailing `\n` or `\r`
    /// cannot slip through silently. An empty trimmed string is returned as `Ok("")`
    /// so the D-Bus handler can substitute the caller's unique sender name.
    pub(super) fn validate_host_id(raw_service: &str) -> Result<String, &'static str> {
        if raw_service.chars().any(is_disallowed_control_or_bidi) {
            return Err("host identifier contains control or bidirectional formatting characters");
        }
        let trimmed = raw_service.trim();
        if trimmed.len() > MAX_HOST_ID_BYTES {
            return Err("host identifier exceeds maximum length of 255 bytes");
        }
        Ok(trimmed.to_string())
    }

    /// Resolve the effective per-owner bucket key, treating `None` or `Some("")` as `bus_name`.
    ///
    /// Prevents items from landing in an un-prunable `""` bucket since `prune_owner("")` is a no-op.
    fn effective_owner_key<'a>(unique_owner: Option<&'a str>, bus_name: &'a str) -> &'a str {
        match unique_owner {
            Some(owner) if !owner.is_empty() => owner,
            _ => bus_name,
        }
    }

    fn owner_item_count(&self, owner_key: &str) -> usize {
        self.items
            .iter()
            .filter(|item| {
                Self::effective_owner_key(item.unique_owner.as_deref(), &item.bus_name) == owner_key
            })
            .count()
    }

    /// Insert or refresh an SNI item while enforcing global and per-owner caps.
    ///
    /// Empty `unique_owner: Some("")` values are normalized to `None` so items fall back to
    /// `bus_name` instead of entering an un-prunable `""` bucket. Re-registering an existing
    /// `registered_id` refreshes `unique_owner` in place even when the global registry is full,
    /// but rejects reassigning it to a different owner already at [`MAX_ITEMS_PER_OWNER`].
    pub(super) fn insert_item(
        &mut self,
        mut addr: SniServiceAddress,
    ) -> Result<bool, RegistryLimitError> {
        if addr.unique_owner.as_deref().is_some_and(str::is_empty) {
            addr.unique_owner = None;
        }
        if let Some(existing_idx) = self
            .items
            .iter()
            .position(|item| item.registered_id == addr.registered_id)
        {
            let existing = &self.items[existing_idx];
            let existing_owner =
                Self::effective_owner_key(existing.unique_owner.as_deref(), &existing.bus_name);
            // Match against `existing.bus_name` because only `unique_owner` is updated in place.
            let new_owner =
                Self::effective_owner_key(addr.unique_owner.as_deref(), &existing.bus_name);
            if new_owner != existing_owner
                && self.owner_item_count(new_owner) >= MAX_ITEMS_PER_OWNER
            {
                return Err(RegistryLimitError::OwnerItems);
            }
            self.items[existing_idx].unique_owner = addr.unique_owner;
            return Ok(false);
        }
        if self.items.len() >= MAX_WATCHER_ITEMS {
            return Err(RegistryLimitError::GlobalItems);
        }
        let owner_key = Self::effective_owner_key(addr.unique_owner.as_deref(), &addr.bus_name);
        if self.owner_item_count(owner_key) >= MAX_ITEMS_PER_OWNER {
            return Err(RegistryLimitError::OwnerItems);
        }
        self.items.push(addr);
        Ok(true)
    }

    /// Insert an external host identifier after validating it and enforcing [`MAX_WATCHER_HOSTS`].
    ///
    /// Rejects empty/whitespace-only IDs as well as control, NUL, Bidi, or overlong IDs as
    /// defense-in-depth matching [`Self::validate_host_id`]. Re-registering an already present
    /// host is idempotent and returns `Ok(false)`.
    pub(super) fn insert_host(&mut self, host_id: String) -> Result<bool, RegistryLimitError> {
        let validated =
            Self::validate_host_id(&host_id).map_err(RegistryLimitError::InvalidHostId)?;
        if validated.is_empty() {
            return Err(RegistryLimitError::InvalidHostId(
                "host identifier must not be empty",
            ));
        }
        if self.hosts.contains(&validated) {
            return Ok(false);
        }
        if self.hosts.len() >= MAX_WATCHER_HOSTS {
            return Err(RegistryLimitError::Hosts);
        }
        self.hosts.insert(validated);
        Ok(true)
    }

    /// Remove all items and host entries owned by `exited_name`, returning removed item IDs.
    pub(super) fn prune_owner(&mut self, exited_name: &str) -> Vec<String> {
        if exited_name.is_empty() {
            return Vec::new();
        }
        let mut removed_ids = Vec::new();
        let mut i = 0;
        while i < self.items.len() {
            let matches_owner = self.items[i].bus_name == exited_name
                || self.items[i].unique_owner.as_deref() == Some(exited_name);
            if matches_owner {
                let removed = self.items.remove(i);
                removed_ids.push(removed.registered_id);
            } else {
                i += 1;
            }
        }
        self.hosts.remove(exited_name);
        removed_ids
    }

    /// A well-known name can be transferred without disconnecting its previous owner.
    /// A late signal must not prune registrations already made by the replacement, or
    /// other names and objects still exported by the previous connection.
    pub(super) fn departed(&mut self, name: &str, owner: &str, vacant: bool) -> Vec<String> {
        self.pending.departed(name, owner);
        if name == owner {
            return self.prune_owner(name);
        }
        // Host names have no per-item ownership record. Preserve the existing
        // host cleanup policy, removing a name only when it becomes unowned.
        if vacant {
            self.hosts.remove(name);
        }
        let mut removed = Vec::new();
        self.items.retain(|item| {
            if item.bus_name == name && item.unique_owner.as_deref() == Some(owner) {
                removed.push(item.registered_id.clone());
                return false;
            }
            true
        });
        removed
    }
}

pub(super) struct WatcherSharedState {
    registry: RwLock<WatcherRegistry>,
    items_tx: watch::Sender<Vec<String>>,
    pub(super) event_tx: broadcast::Sender<SniWatcherEvent>,
}

impl WatcherSharedState {
    pub(super) fn new() -> (
        Arc<Self>,
        watch::Receiver<Vec<String>>,
        broadcast::Receiver<SniWatcherEvent>,
    ) {
        let (items_tx, items_rx) = watch::channel(Vec::new());
        let (event_tx, event_rx) = broadcast::channel(128);
        let shared = Arc::new(Self {
            registry: RwLock::new(WatcherRegistry::default()),
            items_tx,
            event_tx,
        });
        (shared, items_rx, event_rx)
    }

    pub(super) async fn registered_ids(&self) -> Vec<String> {
        let guard = self.registry.read().await;
        guard.registered_ids()
    }

    pub(super) async fn addresses(&self) -> Vec<SniServiceAddress> {
        self.registry.read().await.items.clone()
    }

    pub(super) async fn is_registered_signal(&self, sender: &str, path: &str) -> bool {
        if sender.is_empty() || path.is_empty() {
            return false;
        }
        let guard = self.registry.read().await;
        guard
            .items
            .iter()
            .any(|it| it.object_path == path && it.unique_owner.as_deref() == Some(sender))
    }

    pub(super) async fn register_item(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        raw_service: &str,
    ) -> zbus::fdo::Result<()> {
        let caller = header.sender().ok_or_else(|| {
            zbus::fdo::Error::AccessDenied("Missing SNI registration sender".into())
        })?.as_str();
        let addr = parse_sni_service_registration(raw_service, Some(caller))
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;

        let addr = ownership::resolve(conn, addr).await?;
        self.registry.write().await.pending.begin(&addr)?;
        ownership::authorize(conn, &addr, caller).await?;

        let reg_id = addr.registered_id.clone();
        // Publish the updated snapshot while holding the write lock (`watch::Sender::send` is
        // synchronous) so concurrent registrations/prunes cannot publish out-of-order item lists.
        let changed = {
            let mut guard = self.registry.write().await;
            guard.pending.finish(&addr)?;
            let replacement = guard.items.iter().any(|item| {
                item.registered_id == reg_id && item.unique_owner != addr.unique_owner
            });
            let inserted = guard
                .insert_item((*addr).clone())
                .map_err(|e| zbus::fdo::Error::LimitsExceeded(e.to_string()))?;
            if inserted || replacement {
                let _ = self.items_tx.send(guard.registered_ids());
            }
            inserted || replacement
        };

        if changed {
            let _ = self
                .event_tx
                .send(SniWatcherEvent::ItemRegistered(reg_id.clone()));
            emit_watcher_item_registered(conn, &reg_id).await;
        }
        Ok(())
    }

    pub(super) async fn register_host(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        raw_service: &str,
    ) -> zbus::fdo::Result<()> {
        let validated = WatcherRegistry::validate_host_id(raw_service)
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        let host_id = if validated.is_empty() {
            header
                .sender()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "org.niridesk.StatusNotifierHost".to_string())
        } else {
            validated
        };

        let inserted = {
            let mut guard = self.registry.write().await;
            guard.insert_host(host_id.clone()).map_err(|e| match e {
                RegistryLimitError::InvalidHostId(msg) => {
                    zbus::fdo::Error::InvalidArgs(msg.to_string())
                }
                other => zbus::fdo::Error::LimitsExceeded(other.to_string()),
            })?
        };
        if inserted {
            let _ = self
                .event_tx
                .send(SniWatcherEvent::HostRegistered(host_id));
            emit_watcher_host_registered(conn).await;
        }
        Ok(())
    }

    pub(super) async fn owner_departed(
        &self,
        conn: &Connection,
        name: &str,
        owner: &str,
        vacant: bool,
    ) {
        if name.is_empty() || owner.is_empty() {
            return;
        }
        let removed_ids = {
            let mut guard = self.registry.write().await;
            let removed = guard.departed(name, owner, vacant);
            if !removed.is_empty() {
                let _ = self.items_tx.send(guard.registered_ids());
            }
            removed
        };

        if !removed_ids.is_empty() {
            for id in removed_ids {
                let _ = self
                    .event_tx
                    .send(SniWatcherEvent::ItemUnregistered(id.clone()));
                emit_watcher_item_unregistered(conn, &id).await;
            }
        }
    }
}
