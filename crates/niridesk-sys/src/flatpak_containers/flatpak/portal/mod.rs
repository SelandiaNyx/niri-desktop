//! User-scoped camera and microphone preferences for a verified Flatpak.
//! Reads one selected app on demand. No permission table enumeration, static
//! overrides, capture monitoring, service activation or persistent history.
//! Only existing explicit values can produce a short-lived write review.

mod identity;
mod service;
mod session;
mod transaction;

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use super::FlatpakScope;
use identity::Identity;
pub use identity::candidate_id;
use service::Authority;
pub use transaction::inspect;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Device {
    Camera,
    Microphone,
}

impl Device {
    fn key(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Preference {
    Allow,
    Deny,
    Ask,
    Missing,
    Other,
}

impl Preference {
    fn inverse(self) -> Option<Self> {
        match self {
            Self::Allow => Some(Self::Deny),
            Self::Deny => Some(Self::Allow),
            _ => None,
        }
    }
}

/// Deliberately no raw error strings, peer application IDs or path data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Unsupported,
    Inventory,
    SharedId,
    Launcher,
    Session,
    Stopped,
    Protocol,
    Denied,
    Busy,
    Expired,
    Changed,
    Unavailable,
    Unverified,
}

#[derive(Clone, Eq, PartialEq)]
struct Target {
    identity: Identity,
    authority: Authority,
}

/// The only user-visible app metadata is for the one verified installation.
/// The launcher proof is retained privately for revalidation after review.
pub struct Report {
    target: Target,
    camera: Result<Preference, Issue>,
    microphone: Result<Preference, Issue>,
    inspected: Instant,
}

impl Report {
    pub fn id(&self) -> &str {
        &self.target.identity.installed.app_id
    }
    pub fn scope(&self) -> &FlatpakScope {
        &self.target.identity.installed.scope
    }
    pub fn origin(&self) -> &str {
        &self.target.identity.installed.origin
    }
    pub fn branch(&self) -> &str {
        &self.target.identity.installed.branch
    }
    pub fn preference(&self, device: Device) -> Result<Preference, Issue> {
        match device {
            Device::Camera => self.camera,
            Device::Microphone => self.microphone,
        }
    }

    /// A changed app, deployment, service or effective preference invalidates
    /// an inverse, even if the visible application name stays the same.
    pub fn can_restore(&self, undo: &Undo) -> bool {
        self.target.authority == undo.authority
            && self.target.identity.installation() == undo.installation
            && self.preference(undo.device) == Ok(undo.current)
    }

    pub fn review(&self, device: Device) -> Result<Review, Issue> {
        self.prepare(device, false)
    }

    pub fn review_undo(&self, undo: &Undo) -> Result<Review, Issue> {
        if !self.can_restore(undo) {
            return Err(Issue::Changed);
        }
        self.prepare(undo.device, true)
    }

    fn prepare(&self, device: Device, restoring: bool) -> Result<Review, Issue> {
        fresh(self.inspected)?;
        let before = self.preference(device)?;
        Ok(Review {
            target: self.target.clone(),
            inspected: self.inspected,
            device,
            before,
            after: before.inverse().ok_or(Issue::Unsupported)?,
            restoring,
        })
    }
}

/// One-use review consumed by submit. The expiration starts at the inspection,
/// so leaving a dialog open cannot extend an old decision indefinitely.
pub struct Review {
    target: Target,
    inspected: Instant,
    device: Device,
    before: Preference,
    after: Preference,
    restoring: bool,
}

impl Review {
    pub fn device(&self) -> Device {
        self.device
    }
    pub fn after(&self) -> Preference {
        self.after
    }
    pub fn restoring(&self) -> bool {
        self.restoring
    }
}

/// In-memory inverse scoped to one successful write, never a generic grant.
pub struct Undo {
    authority: Authority,
    installation: identity::Installation,
    device: Device,
    current: Preference,
}

impl Undo {
    pub fn device(&self) -> Device {
        self.device
    }
}

pub struct Applied {
    pub report: Report,
    pub undo: Option<Undo>,
}

fn fresh(inspected: Instant) -> Result<(), Issue> {
    (inspected.elapsed() < Duration::from_secs(60))
        .then_some(())
        .ok_or(Issue::Expired)
}
