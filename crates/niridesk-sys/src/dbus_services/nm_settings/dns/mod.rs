//! DNS is an edit of one selected NetworkManager device and profile.
//! Selection never follows a gateway, display name or route after review.
//! Live and stored operations are independent, versioned and reversible.
//! Only DNS data and object identities can leave the background worker.
//! No secrets, activation requests, network probes or connection snapshots
//! are copied to UI history or written to a separate file.

mod bus;
mod policy;
mod transaction;

#[cfg(test)]
mod tests;

use std::net::IpAddr;

use crate::net_control::{DnsPreset, RemoteIssue};
pub use policy::{DnsFamily, DnsPolicy};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsScope {
    Live,
    Saved,
}

impl DnsScope {
    pub const ALL: [Self; 2] = [Self::Live, Self::Saved];

    fn index(self) -> usize {
        match self {
            Self::Live => 0,
            Self::Saved => 1,
        }
    }
    fn other(self) -> Self {
        match self {
            Self::Live => Self::Saved,
            Self::Saved => Self::Live,
        }
    }
}

/// Only bounded error classes cross into Studio. NetworkManager error
/// messages can include profile names, addresses and third-party input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsIssue {
    Unavailable,
    Unsupported,
    Ambiguous,
    Complex,
    Manual,
    Unknown,
    Session,
    Remote,
    Permission,
    Unsaved,
    Changed,
    Busy,
    Unchanged,
    Cancelled,
    Failed,
    Timeout,
    Unverified,
}

impl From<RemoteIssue> for DnsIssue {
    fn from(issue: RemoteIssue) -> Self {
        match issue {
            RemoteIssue::RemoteSession | RemoteIssue::Connections => Self::Remote,
            _ => Self::Session,
        }
    }
}

/// A concrete activity on one managed Ethernet or Wi-Fi device. Scope is
/// bound to the bus instance as a unique name may be reused after restart.
#[derive(Clone, PartialEq, Eq)]
pub struct DnsDevice {
    bus: String,
    owner: String,
    active: String,
    profile: String,
    device: String,
    interface: String,
    kind: String,
    uuid: String,
    name: String,
}

impl DnsDevice {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn interface(&self) -> &str {
        &self.interface
    }
    pub fn uuid(&self) -> &str {
        &self.uuid
    }

    /// Metadata only. No saved/inactive profiles are enumerated.
    pub async fn list() -> Result<Vec<Self>, DnsIssue> {
        bus::discover().await
    }

    /// Request settings for this selected device only.
    pub async fn inspect(&self) -> Result<DnsReview, DnsIssue> {
        transaction::inspect(self).await
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Record {
    version: u64,
    policy: DnsPolicy,
    blocked: Option<DnsIssue>,
}

#[derive(Clone)]
pub struct DnsReview {
    device: DnsDevice,
    states: [Record; 2],
    effective: Option<Effective>,
    guard: Option<DnsIssue>,
}

/// A family without IP configuration has no resolver list to compare.
/// Do not confuse this case with an unreadable list or a verified mismatch.
#[derive(Clone, PartialEq, Eq, Default)]
struct Effective {
    active: [bool; 2],
    servers: Vec<IpAddr>,
}

impl Effective {
    fn matches(&self, policy: &DnsPolicy) -> bool {
        let mut compared = false;
        for (index, family) in [policy.ipv4(), policy.ipv6()].into_iter().enumerate() {
            let Some(family) = family.filter(|_| self.active[index]) else {
                continue;
            };
            let observed = self
                .servers
                .iter()
                .filter(|ip| ip.is_ipv4() == (index == 0));
            if family.uses_automatic() {
                // Dynamic addresses may be supplied by DHCP/RA. Static
                // additions in a mixed policy must still be present.
                if !family.servers().iter().all(|ip| self.servers.contains(ip)) {
                    return false;
                }
            } else if !observed.eq(family.servers().iter()) {
                return false;
            }
            compared = true;
        }
        compared
    }
}

impl DnsReview {
    pub fn device(&self) -> &DnsDevice {
        &self.device
    }
    pub fn policy(&self, scope: DnsScope) -> &DnsPolicy {
        &self.states[scope.index()].policy
    }
    pub fn issue(&self, scope: DnsScope) -> Option<DnsIssue> {
        self.guard.or(self.states[scope.index()].blocked)
    }
    /// Per-device server reports, never a claim about connectivity or the
    /// global resolver. None and a verified empty list are different states.
    pub fn effective(&self) -> Option<&[IpAddr]> {
        self.effective.as_ref().map(|v| v.servers.as_slice())
    }

    pub fn plan(&self, scope: DnsScope, preset: DnsPreset) -> Result<DnsChange, DnsIssue> {
        if let Some(issue) = self.issue(scope) {
            return Err(issue);
        }
        let proposal = self.policy(scope).preset(preset)?;
        if &proposal == self.policy(scope) {
            return Err(DnsIssue::Unchanged);
        }
        Ok(DnsChange {
            before: self.clone(),
            scope,
            proposal,
        })
    }

    /// A changed owner, activation, either version, permission or effective
    /// server set invalidates the old consent, including a pending inverse.
    pub fn accepts(&self, change: &DnsChange) -> bool {
        self.device == change.before.device
            && self.states == change.before.states
            && self.effective == change.before.effective
            && self.issue(change.scope).is_none()
    }
}

/// Immutable one-direction edit. A verified inverse is the only way to
/// restore a pre-existing custom server set outside the preset list.
#[derive(Clone)]
pub struct DnsChange {
    before: DnsReview,
    scope: DnsScope,
    proposal: DnsPolicy,
}

impl DnsChange {
    pub fn before(&self) -> &DnsReview {
        &self.before
    }
    pub fn after(&self) -> &DnsPolicy {
        &self.proposal
    }
    pub fn scope(&self) -> DnsScope {
        self.scope
    }

    /// Requires explicit review. Errors never trigger activation or an
    /// unverified compensating write. Reinspect to resolve ambiguous outcomes.
    pub async fn apply(self) -> Result<DnsResult, DnsIssue> {
        transaction::apply(self).await
    }
}

pub struct DnsResult {
    pub observed: DnsReview,
    pub undo: Option<DnsChange>,
    /// The applied policy was verified independently of the per-family
    /// resolver lists. A mismatch remains visible and still permits undo.
    pub effective_matches: bool,
}
