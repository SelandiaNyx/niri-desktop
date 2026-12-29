//! Explicit action review only. The desktop and the privileged verifier
//! independently rebuild the same system evidence. No user daemon, shell,
//! inherited endpoint, guest command or arbitrary identifier is accepted.

mod docker;
mod waydroid;
use super::{Action, Inventory, Kind, Reason, Result, read};
use crate::proof;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    System,
    User,
    Bus,
}

impl Endpoint {
    pub const fn path(self) -> &'static str {
        match self {
            Self::System | Self::User => super::super::SYSTEMCTL,
            Self::Bus => "/usr/bin/busctl",
        }
    }
    pub fn trusted(self) -> bool {
        super::super::fixed_identity(self.path()).is_ok()
    }
}

pub trait Monitor {
    fn query(&mut self, endpoint: Endpoint, args: &[&str]) -> Result<String>;
    fn docker_idle(&mut self, pid: u32) -> Result<String>;
}

/// A Docker varlink, SDK or environment option might connect off-machine.
/// Only the service owning the selected local daemon socket may answer.
pub fn docker_idle(pid: u32) -> Result<String> {
    docker::idle(pid)
}

/// The initiator also checks user-scope alternatives, using its own bus.
/// Root never follows the caller's user manager or reads home paths.
pub fn review(reader: &mut impl Monitor, inventory: &Inventory, op: Action) -> Result<String> {
    inventory.permits(op)?;
    // A UI preview may have outlived its service incarnation. Refuse
    // stale endpoints before asking even a read-only workload question.
    if matches!(
        (inventory.kind(), op),
        (Kind::Docker, Action::Stop) | (Kind::Waydroid, Action::Start)
    ) && &read(reader, inventory.kind(), false)? != inventory
    {
        return Err(Reason::Changed);
    }
    let activity = match (inventory.kind(), op) {
        (Kind::Docker, Action::Stop) => reader.docker_idle(inventory.pid()?)?,
        (Kind::Waydroid, Action::Start) => waydroid::absent(reader)?,
        (Kind::Libvirt | Kind::Waydroid, Action::Stop) => return Err(Reason::UnknownWorkload),
        _ => String::new(),
    };
    if &read(reader, inventory.kind(), false)? != inventory {
        return Err(Reason::Changed);
    }
    Ok(proof::content(inventory.revision(), Some(&activity)))
}
