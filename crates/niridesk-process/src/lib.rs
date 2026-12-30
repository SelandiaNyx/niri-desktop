//! Linux process references for the task manager, command palette and priority helper.
//! No GTK, shell command, serialized capability, or permission prompt lives here. Never
//! retain an open fd per row. Reopen a pidfd and validate the sampled identity at use.
//! Call only on a worker, since procfs reads and scheduler calls can block.

mod identity;
mod priority;
mod threads;
pub mod waydroid;

pub use identity::{ProcessTarget, UserSignal, stat_counters};
pub use priority::{
    AUTH_TIMEOUT_MS, PRIORITY_PROTOCOL_PROBE, PriorityRequest, PriorityReview,
    run_authorized_priority,
};
pub use threads::ThreadChange;

use rustix::io::Errno;
use std::io;
use thiserror::Error;

/// Reasons are kept structured until translated by the UI. In particular, neither a stale
/// target nor a kernel refusal means that the user dismissed an authorization dialog.
#[derive(Debug, Error)]
pub enum TargetError {
    #[error("process exited")]
    Gone,
    #[error("process identity changed")]
    Changed,
    #[error("protected process or unverified credentials")]
    Protected,
    #[error("process handles unavailable")]
    Unsupported,
    #[error("invalid process request")]
    Invalid,
    #[error("priority elevation required")]
    ElevationRequired,
    #[error("kernel rejected this operation")]
    Denied,
    #[error("processor mask is unavailable or restricted")]
    RestrictedMask,
    #[error("too many threads")]
    TooManyThreads,
    #[error("thread operation incomplete ({updated} of {total} changed)")]
    Partial { updated: usize, total: usize },
    #[error("process inspection failed: {0}")]
    Io(#[source] io::Error),
}

impl From<Errno> for TargetError {
    fn from(err: Errno) -> Self {
        match err {
            Errno::SRCH | Errno::NOENT => Self::Gone,
            Errno::PERM | Errno::ACCESS => Self::Denied,
            Errno::NOSYS => Self::Unsupported,
            other => Self::Io(other.into()),
        }
    }
}

impl From<io::Error> for TargetError {
    fn from(error: io::Error) -> Self {
        match error.raw_os_error() {
            Some(code) => Errno::from_raw_os_error(code).into(),
            None => Self::Io(error),
        }
    }
}

#[cfg(test)]
mod tests;
