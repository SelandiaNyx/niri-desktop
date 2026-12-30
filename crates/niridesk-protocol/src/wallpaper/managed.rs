//! Versioned wallpaper handoff. The protocol is a value contract,
//! independent of transport, process ownership, decoders and Wayland.
//! A queued load only reserves a generation. Only the matching renderer
//! may mark it displayed, and only the initiating session may commit it.

use serde::{Deserialize, Serialize};

use super::LoadRequest;

mod layout;
pub use layout::{ManagedAssignment, ManagedOutput};

/// Kept separate from both package versions and the binary shell protocol.
pub const MANAGED_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedPhase {
    Idle,
    Loading,
    Displayed,
    Live,
    Failed,
    Unconfirmed,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedState {
    pub version: u16,
    pub daemon_pid: u32,
    /// Incremented on a new load or transfer to a restarted owner.
    pub revision: u64,
    pub phase: ManagedPhase,
    /// The old generation survives until a displayed candidate commits.
    pub installed: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedChange {
    Claim,
    Begin,
    Display,
    Commit,
    Reject,
    Timeout,
    Retire,
}

impl ManagedState {
    pub fn initial(daemon_pid: u32) -> Self {
        Self {
            version: MANAGED_VERSION,
            daemon_pid,
            revision: 0,
            phase: ManagedPhase::Idle,
            installed: None,
        }
    }

    pub fn compatible(&self, pid: u32) -> bool {
        self.version == MANAGED_VERSION
            && self.daemon_pid == pid
            && (2..=i32::MAX as u32).contains(&pid)
            && self.installed.is_none_or(|n| n > 0 && n <= self.revision)
            && match self.phase {
                ManagedPhase::Idle | ManagedPhase::Retired => self.installed.is_none(),
                ManagedPhase::Live => self.installed.is_some(),
                ManagedPhase::Loading
                | ManagedPhase::Displayed
                | ManagedPhase::Failed
                | ManagedPhase::Unconfirmed => {
                    self.revision > 0 && self.installed != Some(self.revision)
                }
            }
    }

    pub fn pending(&self) -> bool {
        matches!(self.phase, ManagedPhase::Loading | ManagedPhase::Displayed)
    }

    /// The receiver also checks the caller pidfd, the complete expected
    /// state and the physical output set before applying this transition.
    /// Arithmetic exhaustion refuses a new operation instead of reusing
    /// the number of an old callback.
    pub fn advance(self, change: ManagedChange) -> Option<Self> {
        use ManagedChange::*;
        use ManagedPhase::*;
        if !self.compatible(self.daemon_pid) || self.phase == Retired {
            return None;
        }
        let mut next = self;
        match change {
            Claim if !self.pending() => {
                next.revision = self.revision.checked_add(1)?;
                next.phase = if self.installed.is_some() { Live } else { Idle };
            }
            Begin if !self.pending() => {
                next.revision = self.revision.checked_add(1)?;
                next.phase = Loading;
            }
            Display if self.phase == Loading => next.phase = Displayed,
            Commit if self.phase == Displayed => {
                next.phase = Live;
                next.installed = Some(self.revision);
            }
            Reject if self.pending() => next.phase = Failed,
            Timeout if self.pending() => next.phase = Unconfirmed,
            Retire if !self.pending() => {
                next.phase = Retired;
                next.installed = None;
            }
            _ => return None,
        }
        Some(next)
    }
}

/// Every mutation compares the entire state, including the phase, on
/// the daemon thread. Old responses and overlapping requests cannot
/// commit another candidate merely because the file names are equal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManagedRequest {
    Inspect,
    Claim {
        expected: ManagedState,
    },
    Prepare {
        expected: ManagedState,
        targets: Vec<String>,
        load: Box<LoadRequest>,
    },
    Commit {
        expected: ManagedState,
    },
    Abort {
        expected: ManagedState,
    },
    Retire {
        expected: ManagedState,
    },
    InspectOutputs,
    PrepareBatch {
        expected: ManagedState,
        entries: Vec<ManagedAssignment>,
    },
}

impl ManagedRequest {
    pub fn expected(&self) -> Option<ManagedState> {
        match self {
            Self::Inspect | Self::InspectOutputs => None,
            Self::Claim { expected }
            | Self::Prepare { expected, .. }
            | Self::PrepareBatch { expected, .. }
            | Self::Commit { expected }
            | Self::Abort { expected }
            | Self::Retire { expected } => Some(*expected),
        }
    }

    /// The expected reply is deterministic and independent of any
    /// server-supplied message text. Inspect is a read and has no prediction.
    pub fn reply(&self) -> Option<ManagedState> {
        let change = match self {
            Self::Inspect | Self::InspectOutputs => return None,
            Self::Claim { .. } => ManagedChange::Claim,
            Self::Prepare { .. } => ManagedChange::Begin,
            Self::PrepareBatch { entries, .. } => {
                if !ManagedAssignment::valid_batch(entries) {
                    return None;
                }
                ManagedChange::Begin
            }
            Self::Commit { .. } => ManagedChange::Commit,
            Self::Abort { .. } => ManagedChange::Timeout,
            Self::Retire { .. } => ManagedChange::Retire,
        };
        self.expected()?.advance(change)
    }
}

#[cfg(test)]
mod tests;
