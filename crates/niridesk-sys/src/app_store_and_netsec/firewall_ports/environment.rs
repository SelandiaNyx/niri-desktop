//! Desktop-side firewall observer. Fixed trusted tools, no tty, locale
//! independent output and a total deadline. Root repeats the same checks
//! under a cross-process lock. A rejection never carries command output.

use super::FirewallIssue;
use crate::polkit::{self, PkexecError};
use niridesk_config::firewall::{self, File, Issue, Monitor, Request, Tool};
use std::time::{Duration, Instant};

impl From<Issue> for FirewallIssue {
    fn from(issue: Issue) -> Self {
        match issue {
            Issue::Unreadable => Self::Unreadable,
            Issue::RemoteAccess => Self::RemoteAccess,
            Issue::Conflict => Self::Conflict,
            Issue::Stale => Self::Stale,
            Issue::Protected => Self::Protected,
            Issue::Invalid => Self::Invalid,
            Issue::Failed => Self::Failed,
            Issue::Unverified => Self::Unverified,
        }
    }
}

pub(super) struct Local(Instant);

impl Local {
    pub(super) fn new() -> Self {
        Self(Instant::now() + Duration::from_secs(5))
    }
    pub(super) fn remote(&mut self) -> Result<(), FirewallIssue> {
        let remote = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .iter()
            .any(|key| std::env::var_os(key).is_some());
        firewall::guard_remote(self, remote).map_err(Into::into)
    }
}

impl Monitor for Local {
    fn actor(&self) -> u32 {
        crate::fs_safe::effective_uid()
    }
    fn installed(&self, tool: Tool) -> bool {
        tool.trusted()
    }
    fn policy(&self, active: Option<&str>) -> firewall::Result<firewall::SavedPolicy> {
        firewall::SavedPolicy::system(active)
    }
    fn read(&mut self, file: File) -> firewall::Result<String> {
        file.load()
    }
    fn query(&mut self, tool: Tool, args: &[&str]) -> firewall::Result<String> {
        const LIMIT: usize = 256 * 1024;
        // The user-side API must not invoke UFW's interactive root checks.
        if matches!(tool, Tool::Daemon | Tool::Offline | Tool::Ufw) || !tool.trusted() {
            return Err(Issue::Unreadable);
        }
        if tool == Tool::Busctl && args.get(7) != Some(&"org.freedesktop.DBus") {
            let budget = self
                .0
                .checked_duration_since(Instant::now())
                .ok_or(Issue::Unreadable)?;
            return polkit::firewall::read_public(args, budget);
        }
        let mut cmd = std::process::Command::new(tool.path());
        cmd.env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin")
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1")
            .env("PYTHONNOUSERSITE", "1")
            .args(args);
        let left = self
            .0
            .checked_duration_since(Instant::now())
            .ok_or(Issue::Unreadable)?;
        let out = polkit::run_command_output_bounded_sync(
            cmd,
            left.min(crate::app_store_and_netsec::SHORT_PROBE_TIMEOUT),
            LIMIT + 1,
            "firewall observation",
        )
        .map_err(|_| Issue::Unreadable)?;
        if !out.status.success() || out.stdout.len() > LIMIT || !out.stderr.is_empty() {
            return Err(Issue::Unreadable);
        }
        String::from_utf8(out.stdout).map_err(|_| Issue::Unreadable)
    }
}

pub(super) async fn submit(
    request: &Request,
    gate: impl Future<Output = Result<(), FirewallIssue>> + Send,
) -> Result<(), FirewallIssue> {
    let confirmed = polkit::submit_firewall(request, gate)
        .await
        .map_err(|e| match e {
            PkexecError::Dismissed => FirewallIssue::Cancelled,
            PkexecError::AuthOrExecFailed(_) | PkexecError::NotFound => FirewallIssue::Denied,
            PkexecError::CommandFailed { code: 4, .. } => FirewallIssue::Stale,
            _ => FirewallIssue::Unverified,
        })??;
    if confirmed != request.receipt() {
        return Err(FirewallIssue::Unverified);
    }
    Ok(())
}

/// Studio has separate host and rule cards. Prevent their two prompts from
/// racing, including when the UI initiating one operation has been closed.
pub(crate) struct MutationGuard(());
static MUTATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl MutationGuard {
    pub(crate) fn acquire() -> Result<Self, FirewallIssue> {
        MUTATING
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::Acquire,
                std::sync::atomic::Ordering::Relaxed,
            )
            .map(|_| Self(()))
            .map_err(|_| FirewallIssue::Stale)
    }
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        MUTATING.store(false, std::sync::atomic::Ordering::Release);
    }
}
