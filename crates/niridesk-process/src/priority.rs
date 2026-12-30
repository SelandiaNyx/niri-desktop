//! Bounded request for the separately installed Polkit priority helper. The
//! request conveys which process was selected before authorization, never authority.
//! After authentication the helper derives ownership from PKEXEC_UID and checks the
//! actual kernel state again. No flags for paths, commands, signals or other users.

use crate::{
    ProcessTarget, TargetError, ThreadChange,
    identity::{active_uid, positive_pid},
};
use rustix::time::{ClockId, clock_gettime};

mod snapshot;
mod wire;
use snapshot::Snapshot;
use wire::Wire;

const VERSION: &str = "nice-v2";
pub const PRIORITY_PROTOCOL_PROBE: &str = "--check-priority-v2";
const REVIEW_MS: u64 = 60_000;
pub const AUTH_TIMEOUT_MS: u64 = 30_000;

pub(crate) fn boot_ms() -> u64 {
    // BOOTTIME includes suspend. A pending prompt must not become valid again on wake.
    let now = clock_gettime(ClockId::Boottime);
    (now.tv_sec as u64)
        .saturating_mul(1000)
        .saturating_add(now.tv_nsec as u64 / 1_000_000)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorityRequest {
    target: ProcessTarget,
    nice: i32,
}

impl PriorityRequest {
    pub fn new(target: ProcessTarget, nice: i32) -> Result<Self, TargetError> {
        positive_pid(target.pid)?;
        if !(-20..=19).contains(&nice) {
            return Err(TargetError::Invalid);
        }
        Ok(Self { target, nice })
    }

    pub fn try_unprivileged(self) -> Result<ThreadChange, TargetError> {
        self.preflight()?.apply_unprivileged()
    }

    /// No write takes place during preflight, even when only the last
    /// worker needs authorization. The UI displays this exact decision.
    pub fn preflight(self) -> Result<PriorityReview, TargetError> {
        let issued = boot_ms();
        let observed = Snapshot::read(self, active_uid()?, issued.saturating_add(REVIEW_MS))?;
        let (threads, changed, raised) = observed.counts(self.nice);
        Ok(PriorityReview {
            request: self,
            issued,
            before: observed.version(self, issued, false),
            after: observed.version(self, issued, true),
            threads,
            changed,
            raised,
        })
    }
}

/// Held only for one selection. Not serializable, cloneable or a grant of
/// authority. Creating a second request requires another live preflight.
#[derive(Debug)]
pub struct PriorityReview {
    request: PriorityRequest,
    issued: u64,
    before: [u8; 32],
    after: [u8; 32],
    threads: usize,
    changed: usize,
    raised: usize,
}

impl PriorityReview {
    pub fn remaining_ms(&self) -> u64 {
        self.issued
            .saturating_add(REVIEW_MS)
            .saturating_sub(boot_ms())
    }

    pub fn thread_count(&self) -> usize {
        self.threads
    }
    pub fn changed_count(&self) -> usize {
        self.changed
    }
    pub fn raised_count(&self) -> usize {
        self.raised
    }
    pub fn nice(&self) -> i32 {
        self.request.nice
    }
    pub fn pid(&self) -> i32 {
        self.request.target.pid
    }

    pub fn requires_authorization(&self) -> bool {
        authorization_needed(self.request.nice, self.changed, self.raised)
    }

    fn current(&self, uid: u32) -> Result<Snapshot, TargetError> {
        let end = self.issued.saturating_add(REVIEW_MS);
        if boot_ms() >= end {
            return Err(TargetError::Changed);
        }
        let current = Snapshot::read(self.request, uid, end)?;
        if current.version(self.request, self.issued, false) != self.before || boot_ms() >= end {
            return Err(TargetError::Changed);
        }
        Ok(current)
    }

    pub fn apply_unprivileged(self) -> Result<ThreadChange, TargetError> {
        if self.requires_authorization() {
            return Err(TargetError::ElevationRequired);
        }
        let uid = active_uid()?;
        let current = self.current(uid)?;
        if current.requires_authorization(self.request.nice) {
            return Err(TargetError::Changed);
        }
        current.apply(self.request, uid, self.issued.saturating_add(REVIEW_MS))
    }

    /// Re-check the review before starting a fresh, independent Polkit
    /// deadline. The independently installed helper repeats the check.
    pub fn authorization_args(&self) -> Result<Vec<String>, TargetError> {
        if !self.requires_authorization() {
            return Err(TargetError::Invalid);
        }
        let current = self.current(active_uid()?)?;
        let issued = boot_ms();
        Ok(Wire {
            request: self.request,
            issued,
            version: current.version(self.request, issued, false),
        }
        .encode())
    }

    pub fn verify_result(&self) -> Result<(), TargetError> {
        let end = boot_ms().saturating_add(AUTH_TIMEOUT_MS);
        let current = Snapshot::read(self.request, active_uid()?, end)?;
        if current.version(self.request, self.issued, false) != self.after {
            return Err(TargetError::Changed);
        }
        Ok(())
    }
}

fn authorization_needed(nice: i32, changed: usize, raised: usize) -> bool {
    raised > 0 || (nice < 0 && changed > 0)
}

pub(crate) fn number<T: std::str::FromStr + ToString>(s: &str) -> Result<T, TargetError> {
    if s.len() > 20 {
        return Err(TargetError::Invalid);
    }
    let n = s.parse::<T>().map_err(|_| TargetError::Invalid)?;
    if n.to_string() != s {
        return Err(TargetError::Invalid);
    }
    Ok(n)
}

/// Both scheduler operations must identify the caller from the Polkit environment,
/// never from an argument, the guest or a desktop entry.
pub(crate) fn authorized_caller() -> Result<u32, TargetError> {
    if active_uid()? != 0 {
        return Err(TargetError::Protected);
    }
    let caller = std::env::var("PKEXEC_UID").map_err(|_| TargetError::Protected)?;
    let uid = number::<u32>(&caller)?;
    if uid == 0 || uid == u32::MAX {
        return Err(TargetError::Protected);
    }
    Ok(uid)
}

/// Invoked **only** by the root-owned installed helper. Do not grant any file
/// capabilities, setuid bit, or implicit authorization to this executable.
pub fn run_authorized_priority(args: &[String]) -> Result<ThreadChange, TargetError> {
    let uid = authorized_caller()?;
    wire::verify_installation()?;
    let wire = Wire::decode(args, uid, boot_ms())?;
    let end = wire.issued.saturating_add(AUTH_TIMEOUT_MS);
    let current = Snapshot::read(wire.request, uid, end)?;
    if !current.requires_authorization(wire.request.nice)
        || current.version(wire.request, wire.issued, false) != wire.version
    {
        return Err(TargetError::Changed);
    }
    current.apply(wire.request, uid, end)
}

#[cfg(test)]
mod tests;
