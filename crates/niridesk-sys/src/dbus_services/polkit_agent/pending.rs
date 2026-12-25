//! Bounded pending authentication session registry for `dbus_services::polkit_agent`.
//!
//! - **What this file owns**: `PolkitAgentDbusError`, `PendingRegistry`, monotonic session
//!   tokens, capacity enforcement (`MAX_POLKIT_PENDING_SESSIONS`), and drop-safe `PendingCookieGuard`.
//! - **Explicitly does NOT own**: D-Bus object export (`agent_dbus.rs`) or helper I/O (`helper.rs`).
//! - **Concurrency invariant**: Each registered cookie slot carries a unique monotonic `u64` token.
//!   When a duplicate cookie replaces an older request, the displaced sender is cancelled immediately
//!   and the older task's `PendingCookieGuard` refuses to remove the newer session's entry on drop.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{Mutex, oneshot};

/// Maximum number of concurrent pending Polkit authentication prompts held in memory.
pub(super) const MAX_POLKIT_PENDING_SESSIONS: usize = 16;

/// Standard Polkit agent D-Bus error codes returned to `polkitd` from `BeginAuthentication`.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub(super) enum PolkitAgentDbusError {
    Cancelled(String),
    Failed(String),
}

struct PendingEntry {
    token: u64,
    tx: oneshot::Sender<Result<(), PolkitAgentDbusError>>,
}

/// Shared registry of active `BeginAuthentication` calls awaiting helper completion or cancellation.
#[derive(Clone, Default)]
pub(super) struct PendingRegistry {
    map: Arc<Mutex<HashMap<String, PendingEntry>>>,
    next_token: Arc<AtomicU64>,
}

impl PendingRegistry {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Insert a pending cookie session, rejecting new cookies when at capacity.
    ///
    /// Replacing an already-present cookie does not grow the map, cancels the displaced request,
    /// and returns a fresh token scoped exclusively to the new caller.
    pub(super) async fn insert_or_replace(
        &self,
        cookie: String,
    ) -> Result<(PendingCookieGuard, oneshot::Receiver<Result<(), PolkitAgentDbusError>>), PolkitAgentDbusError>
    {
        let (done_tx, done_rx) = oneshot::channel();
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let mut map = self.map.lock().await;
        if !map.contains_key(&cookie) && map.len() >= MAX_POLKIT_PENDING_SESSIONS {
            return Err(PolkitAgentDbusError::Failed(
                "too many pending Polkit authentication requests".into(),
            ));
        }
        if let Some(prev) = map.insert(
            cookie.clone(),
            PendingEntry {
                token,
                tx: done_tx,
            },
        ) {
            let _ = prev.tx.send(Err(PolkitAgentDbusError::Cancelled(
                "replaced by newer authentication request".into(),
            )));
        }
        drop(map);

        let guard = PendingCookieGuard {
            registry: self.clone(),
            cookie,
            token,
            armed: true,
        };
        Ok((guard, done_rx))
    }

    /// Remove an entry only if it still matches `token` (prevents stale cleanup races).
    pub(super) async fn remove_if_token(&self, cookie: &str, token: u64) {
        let mut map = self.map.lock().await;
        if map.get(cookie).is_some_and(|entry| entry.token == token) {
            map.remove(cookie);
        }
    }

    /// Resolve a pending cookie as authorized.
    pub(super) async fn complete(&self, cookie: &str) {
        if let Some(entry) = self.map.lock().await.remove(cookie) {
            let _ = entry.tx.send(Ok(()));
        }
    }

    /// Cancel a pending cookie with the provided reason message.
    pub(super) async fn cancel(&self, cookie: &str, reason: &str) {
        if let Some(entry) = self.map.lock().await.remove(cookie) {
            let _ = entry.tx.send(Err(PolkitAgentDbusError::Cancelled(reason.into())));
        }
    }

    /// Cancel and drain every pending session (used on unregister).
    pub(super) async fn drain_all(&self, reason: &str) {
        let mut map = self.map.lock().await;
        for (_, entry) in map.drain() {
            let _ = entry.tx.send(Err(PolkitAgentDbusError::Cancelled(reason.into())));
        }
    }

    /// Best-effort non-blocking drain used from `Drop`.
    pub(super) fn try_drain_all(&self, reason: &str) {
        if let Ok(mut map) = self.map.try_lock() {
            for (_, entry) in map.drain() {
                let _ = entry.tx.send(Err(PolkitAgentDbusError::Cancelled(reason.into())));
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn len(&self) -> usize {
        self.map.lock().await.len()
    }
}

/// RAII cleanup guard ensuring cancelled/aborted `BeginAuthentication` futures never leak slots.
pub(super) struct PendingCookieGuard {
    registry: PendingRegistry,
    cookie: String,
    token: u64,
    armed: bool,
}

impl PendingCookieGuard {
    /// Remove the guarded entry asynchronously (if still owned by this token) and disarm drop.
    pub(super) async fn disarm_and_remove(mut self) {
        self.armed = false;
        self.registry
            .remove_if_token(&self.cookie, self.token)
            .await;
    }

    #[cfg(test)]
    pub(super) fn token(&self) -> u64 {
        self.token
    }
}

impl Drop for PendingCookieGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut map) = self.registry.map.try_lock() {
            if map
                .get(&self.cookie)
                .is_some_and(|entry| entry.token == self.token)
            {
                map.remove(&self.cookie);
            }
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let registry = self.registry.clone();
            let cookie = std::mem::take(&mut self.cookie);
            let token = self.token;
            handle.spawn(async move {
                registry.remove_if_token(&cookie, token).await;
            });
        }
    }
}
