//! One-shot Polkit target for one verified membership or the calling
//! user's registered login shell. No free-form paths, command strings,
//! user provisioning or persistent privilege. Only a fixed utility runs
//! under a deadline. The chosen login shell is never executed here.
//! Self-test exercises only rejection paths and performs no host reads.

mod command;
mod login_shell;
mod state;
#[cfg(test)]
mod tests;

use niridesk_config::accounts::{
    GPASSWD, LocalAccounts, LoginShellRequest, MembershipRequest, authorization_tick,
    trusted_gpasswd,
};
use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
use rustix::process::{geteuid, getuid};
use std::process::ExitCode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Refusal {
    Request = 64,
    Changed = 65,
    PrivateState = 66,
    Locked = 67,
    LastAdmin = 68,
    Unavailable = 69,
    Caller = 70,
    TimedOut = 71,
    Unverified = 72,
    Write = 73,
    OtherAdministratorRequired = 74,
}

fn actor(raw: &str) -> Option<u32> {
    let id = raw.parse::<u32>().ok()?;
    (id != 0 && id != u32::MAX && id.to_string() == raw).then_some(id)
}

fn check(snapshot: &LocalAccounts, request: &MembershipRequest, uid: u32) -> Result<(), Refusal> {
    request.validate(snapshot).map_err(|_| Refusal::Changed)?;
    request
        .check_actor(snapshot, uid)
        .map_err(|error| match error {
            niridesk_config::accounts::AccountError::OtherAdministratorRequired => {
                Refusal::OtherAdministratorRequired
            }
            _ => Refusal::Caller,
        })
}

fn fixed_arguments(request: &MembershipRequest) -> [&str; 4] {
    [
        if request.add() { "-a" } else { "-d" },
        request.username(),
        "--",
        request.group(),
    ]
}

/// Do not join an in-progress shadow-utils change. Its own group lock is
/// normally acquired only after reading records. We neither acquire nor
/// delete administrative lock files, including stale locks.
fn no_pending_edits() -> bool {
    [
        "/etc/group.lock",
        "/etc/gshadow.lock",
        "/etc/passwd.lock",
        "/etc/shadow.lock",
    ]
    .iter()
    .all(|p| std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound))
}

fn postcondition(
    before: &LocalAccounts,
    request: &MembershipRequest,
    result: Result<(), Refusal>,
    after: &LocalAccounts,
    private: Result<(), Refusal>,
) -> Result<(), Refusal> {
    // Every nonzero exit, late write or unknown change is terminal. A
    // second command could undo unrelated work or update just one file.
    if private.is_err() {
        return Err(Refusal::Unverified);
    }
    if let Err(error) = result {
        return if before == after {
            Err(error)
        } else {
            Err(Refusal::Unverified)
        };
    }
    request
        .verify(before, after)
        .map_err(|_| Refusal::Unverified)
}

fn begin(issued: i64, self_only: Option<u32>) -> Result<(u32, std::os::fd::OwnedFd), Refusal> {
    if !getuid().is_root() || !geteuid().is_root() {
        return Err(Refusal::Caller);
    }
    let uid = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|v| actor(&v))
        .ok_or(Refusal::Caller)?;
    if self_only.is_some_and(|expected| uid != expected) {
        return Err(Refusal::Caller);
    }
    if !command::timely(issued, authorization_tick()) {
        return Err(Refusal::TimedOut);
    }
    if !trusted_gpasswd() {
        return Err(Refusal::Unavailable);
    }
    // Concurrent Studio helpers must not both approve removing a
    // different "second" administrator. Serialize before reading state.
    // Keep the lock in the helper through readback. Never pass it to
    // gpasswd or distribution hooks, which use their own database locks.
    let slot = open(
        GPASSWD,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| Refusal::Unavailable)?;
    flock(&slot, FlockOperation::NonBlockingLockExclusive).map_err(|_| Refusal::Changed)?;
    if !no_pending_edits() {
        return Err(Refusal::Changed);
    }
    Ok((uid, slot))
}

fn authorized(request: &MembershipRequest, issued: i64) -> Result<(), Refusal> {
    let (uid, _slot) = begin(issued, None)?;
    let snapshot = LocalAccounts::read().map_err(|_| Refusal::Changed)?;
    check(&snapshot, request, uid)?;
    state::authorize(&snapshot, request, uid)?;
    // Recheck after reading private files. External administration tools
    // do not honor our own serialization lock.
    let latest = LocalAccounts::read().map_err(|_| Refusal::Changed)?;
    check(&latest, request, uid)?;
    if latest != snapshot || !trusted_gpasswd() || !no_pending_edits() {
        return Err(Refusal::Changed);
    }
    if !command::timely(issued, authorization_tick()) {
        return Err(Refusal::TimedOut);
    }
    let result = command::run(request);
    let after = LocalAccounts::read().map_err(|_| Refusal::Unverified)?;
    let private = state::authorize(&after, request, uid);
    postcondition(&snapshot, request, result, &after, private)
}

fn reject_checks() -> bool {
    actor("0").is_none()
        && actor("001").is_none()
        && LoginShellRequest::parse(&[]).is_none()
        && LoginShellRequest::parse(&[
            "login-shell-v1".into(),
            "root".into(),
            "0".into(),
            "0".into(),
            "/bin/bash".into(),
            "/usr/bin/false".into(),
            "0".repeat(64),
        ])
        .is_none()
        && MembershipRequest::parse(&[]).is_none()
        && MembershipRequest::parse(&["--help".into()]).is_none()
        && MembershipRequest::parse(&[
            "membership-v1".into(),
            "add".into(),
            "root".into(),
            "0".into(),
            "0".into(),
            "wheel".into(),
            "998".into(),
            "0".repeat(64),
        ])
        .is_none()
}

fn main() -> ExitCode {
    let Some(args) = std::env::args_os()
        .skip(1)
        .take(10)
        .map(|v| v.into_string().ok().filter(|s| s.len() <= 64))
        .collect::<Option<Vec<_>>>()
    else {
        return ExitCode::from(Refusal::Request as u8);
    };
    if args.as_slice() == ["--self-test"] {
        return if reject_checks() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let Some((time, wire)) = args.split_last() else {
        return ExitCode::from(Refusal::Request as u8);
    };
    let Some(issued) = time
        .parse::<i64>()
        .ok()
        .filter(|value| *value >= 0 && value.to_string() == *time)
    else {
        return ExitCode::from(Refusal::Request as u8);
    };
    let result = if let Some(request) = MembershipRequest::parse(wire) {
        authorized(&request, issued)
    } else if let Some(request) = LoginShellRequest::parse(wire) {
        login_shell::authorized(&request, issued)
    } else {
        Err(Refusal::Request)
    };
    match result {
        Err(error) => ExitCode::from(error as u8),
        Ok(()) => ExitCode::SUCCESS,
    }
}
