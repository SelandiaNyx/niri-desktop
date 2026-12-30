//! Saved profiles and tunnel operations bound to one NM instance and
//! revision. A display row, UUID or SSID is never a write capability.
//! Reviews carry public metadata only. Secret-free settings are re-read on
//! the worker, used for one guarded operation, and never persisted by Studio.

mod account;
mod bus;
mod model;
mod physical;
mod policy;
mod transaction;

pub use bus::wifi;

#[cfg(test)]
mod tests;

use super::types_and_encode::NmSettingsMap;
use crate::net_advanced::NmSavedConnection;
use crate::net_control::RemoteIssue;
use bus::tunnel::TunnelProof;
use model::{Identity, Network, Route};
use physical::Binding;
use std::sync::Arc;

/// No arbitrary method name, profile deletion, migration or credential edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Automatic(bool),
    Connect,
    Disconnect,
}

impl Action {
    pub fn reverse(self) -> Self {
        match self {
            Self::Automatic(value) => Self::Automatic(!value),
            Self::Connect => Self::Disconnect,
            Self::Disconnect => Self::Connect,
        }
    }
}

/// A fixed category is sufficient for remediation. Never render details
/// from NM or a VPN plugin because they may include addresses or secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Unavailable,
    Unsupported,
    Incomplete,
    Changed,
    Busy,
    Transition,
    Unsaved,
    Complex,
    VpnPolicy,
    DeviceSelection,
    Occupied,
    AccessPoint,
    Volatile,
    RadioBlocked,
    NoRadio,
    WifiOff,
    WifiRestricted,
    SavedChoice,
    BadPassphrase,
    ScanUnavailable,
    NeedsRefresh,
    Protected,
    Remote,
    Session,
    Permission,
    Cancelled,
    Failed,
    Timeout,
    Unverified,
    Unchanged,
}

impl From<RemoteIssue> for Issue {
    fn from(value: RemoteIssue) -> Self {
        match value {
            RemoteIssue::RemoteSession | RemoteIssue::Connections => Self::Remote,
            _ => Self::Session,
        }
    }
}

/// Non-authoritative metadata with an opaque, revision-bound selector.
/// The settings dictionary and all plugin configuration stay on the worker.
#[derive(Clone, PartialEq, Eq)]
pub struct Profile {
    identity: Identity,
    summary: NmSavedConnection,
    network: Arc<Network>,
    shared: bool,
    blocked: Option<Issue>,
    automatic: Option<Issue>,
    runtime: Option<Issue>,
}

impl Profile {
    pub fn summary(&self) -> &NmSavedConnection {
        &self.summary
    }

    pub fn shared(&self) -> bool {
        self.shared
    }

    pub fn runtime_action(&self) -> Action {
        if self.summary.is_active {
            Action::Disconnect
        } else {
            Action::Connect
        }
    }

    pub fn automatic_action(&self) -> Action {
        Action::Automatic(!self.summary.autoconnect)
    }

    pub fn restriction(&self, action: Action) -> Option<Issue> {
        self.route(action).err()
    }

    pub async fn review(&self, action: Action) -> Result<Change, Issue> {
        transaction::prepare(self, action).await
    }
}

pub struct Inventory {
    profiles: Vec<Profile>,
    incomplete: bool,
}

impl Inventory {
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }
    pub fn incomplete(&self) -> bool {
        self.incomplete
    }
}

pub async fn list() -> Result<Inventory, Issue> {
    bus::list().await
}

/// A narrow Home probe. It reads only active objects and their netdev
/// identities, never saved settings or the agent's credential store.
pub async fn active_tunnels() -> Result<Vec<NmSavedConnection>, Issue> {
    bus::active_tunnels().await
}

/// Reuse the caller's system connection. A partial observation cannot
/// prove absence. Let the status widget show an unconfirmed badge.
pub(crate) async fn active_on(conn: &zbus::Connection) -> Result<Vec<NmSavedConnection>, Issue> {
    bus::active_on(conn).await
}

pub struct Change {
    roaming_accepted: bool,
    before: Profile,
    action: Action,
    route: Route,
    binding: Option<Binding>,
    tunnel: Option<Arc<TunnelProof>>,
}

impl Change {
    pub fn profile(&self) -> &Profile {
        &self.before
    }
    pub fn action(&self) -> Action {
        self.action
    }
    /// Explicit interface for a direct connection or the tunnel's base.
    pub fn via(&self) -> Option<&str> {
        self.route.via()
    }
    pub fn primary_disconnect(&self) -> bool {
        matches!(&self.route, Route::Direct(d) if d.primary && d.current.is_some())
    }
    /// Public radio identity only, never a credential or agent output.
    pub fn wireless_target(&self) -> Option<(&str, &str)> {
        if self.roaming_network().is_some() {
            return None;
        }
        let [ap] = self.binding.as_ref()?.wifi.as_slice() else {
            return None;
        };
        Some((&ap.ssid, &ap.bssid))
    }
    /// Public SSID and number of observed candidates for an unpinned
    /// activation. The manager may automatically select or change the AP.
    pub fn roaming_network(&self) -> Option<(&str, usize)> {
        let binding = self.binding.as_ref()?;
        if self.action != Action::Connect || !binding.roaming {
            return None;
        }
        Some((&binding.wifi.first()?.ssid, binding.wifi.len()))
    }

    /// Called only after explicit consent to network-level association.
    /// A new review, including an undo, always starts unconfirmed.
    pub fn accept_roaming(&mut self) -> Result<(), Issue> {
        self.roaming_network().ok_or(Issue::AccessPoint)?;
        self.roaming_accepted = true;
        Ok(())
    }
    pub fn open_wireless(&self) -> bool {
        self.binding
            .as_ref()
            .and_then(|b| b.wifi.first())
            .is_some_and(|ap| ap.flags & 1 == 0)
    }
    /// True when the operation may immediately change routing. No reachability or
    /// traffic protection can be inferred from successful activation.
    pub fn may_route_traffic(&self) -> bool {
        !matches!(self.action, Action::Automatic(_))
    }
    pub async fn apply(self) -> Result<Receipt, Issue> {
        transaction::apply(self).await
    }
}

/// Only the observed post-state can request a reversal. An undo is a new
/// review with another check, never an unconditional retry of a command.
#[derive(Clone)]
pub struct Receipt {
    // Never use the old grant to restore a new revision. A connection
    // can still be disconnected after a fresh, explicit review.
    updated_on_connect: bool,
    current: Profile,
    inverse: Action,
    binding: Option<Binding>,
    tunnel: Option<Arc<TunnelProof>>,
}

impl Receipt {
    pub fn revision_changed_on_connect(&self) -> bool {
        self.updated_on_connect
    }
    pub fn profile(&self) -> &Profile {
        &self.current
    }
    pub fn restriction(&self) -> Option<Issue> {
        self.current.restriction(self.inverse)
    }
    pub async fn review_undo(&self) -> Result<Change, Issue> {
        self.require_same_link(self.current.review(self.inverse).await?)
    }
    fn require_same_link(&self, change: Change) -> Result<Change, Issue> {
        if self.binding != change.binding || self.tunnel != change.tunnel {
            return Err(Issue::Changed);
        }
        Ok(change)
    }
}

struct Observation {
    profile: Profile,
    settings: NmSettingsMap,
}
