//! Dedicated service-v1 authority. Check the original caller, require an
//! empty commit after READY, and independently rebuild the approved state
//! as root. A stale or replayed review never reaches the writer. No caller
//! can supply a filesystem path, environment, bus, command or free options.

mod container;
pub(super) mod firewall;
mod manager;
// Keep the process primitive private to each crate. The library exposes
// only closed typed policies, never a generic program launcher.
#[path = "../../bounded_command.rs"]
mod process;
#[cfg(test)]
mod tests;

use niridesk_config::{
    proof::{self, Operation},
    services::{Request, Snapshot, Target},
};
use niridesk_fs::transaction::{Directory, Lock};
use std::{
    io::{self, ErrorKind},
    path::Path,
};

trait Control {
    fn inspect(&mut self, target: &Target, install: bool) -> io::Result<Snapshot>;
    // Domain-specific checks may be expensive. They run under the replay
    // lock before the last manager inspection and never dispatch a job.
    fn guard(&mut self, request: &Request) -> io::Result<()>;
    fn dispatch(&mut self, request: &Request) -> io::Result<()>;
}

fn stale() -> io::Error {
    ErrorKind::AlreadyExists.into()
}

fn parse(args: &[String], actor: u32) -> io::Result<Request> {
    let request = Request::parse(args).ok_or(ErrorKind::InvalidInput)?;
    if request.actor() != actor {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if !request.timely(Request::tick()) {
        return Err(stale());
    }
    Ok(request)
}

pub(super) fn apply(args: &[String], actor: u32) -> io::Result<()> {
    let request = parse(args, actor)?;
    if super::channel::receive_parts(Operation::Undo, 0)?.is_some() {
        return Err(ErrorKind::InvalidData.into());
    }
    let state = state_directory()?;
    let result = commit(&state, &request, &mut manager::Manager)?;
    super::channel::confirm(&result).map_err(|_| io::Error::other("service receipt lost"))
}

/// Firewall commands and manager jobs share a lock and replay window.
/// A CLI rule cannot race a Studio service change in another process.
fn state_directory() -> io::Result<Directory> {
    Directory::open(Path::new("/"), 0)?
        .child("run".as_ref(), false, false)?
        .child("niridesk-config".as_ref(), true, true)?
        .child("services".as_ref(), true, true)
}

/// A small, root-private set of recent request digests prevents repeats
/// even for completed one-shot jobs whose manager state may be collected.
/// Keep entries a little longer than the maximum request age. Never store
/// unit names, environment data or authentication details.
fn reserve(state: &Directory, lock: &Lock<'_>, token: &str) -> io::Result<()> {
    const LIMIT: usize = 24 * 1024;
    let name = "recent".as_ref();
    let previous = state.read(name, LIMIT)?;
    let now = Request::tick();
    let mut next = String::new();
    if let Some(file) = &previous {
        let raw = std::str::from_utf8(&file.data).map_err(|_| stale())?;
        for line in raw.lines() {
            let (time, key) = line.split_once(' ').ok_or_else(stale)?;
            let last = time.parse::<i64>().map_err(|_| stale())?;
            if last < 0 || last > now || !proof::is_token(key) {
                return Err(stale());
            }
            if now - last <= 60 {
                if key == token {
                    return Err(stale());
                }
                next.push_str(line);
                next.push('\n');
            }
        }
    }
    next.push_str(&format!("{now} {token}\n"));
    if next.len() > LIMIT {
        return Err(stale());
    }
    lock.replace(
        name,
        LIMIT,
        previous.as_ref(),
        Some((next.as_bytes(), 0o600)),
        |_| Ok(()),
    )?;
    Ok(())
}

fn verify(request: &Request, control: &mut impl Control) -> io::Result<()> {
    if !request.timely(Request::tick()) {
        return Err(stale());
    }
    let source = request
        .timer()
        .map(|target| control.inspect(target, false))
        .transpose()
        .map_err(|_| stale())?;
    let view = control
        .inspect(request.target(), request.action().permanent())
        .map_err(|_| stale())?;
    request.verify(&view, source.as_ref()).map_err(|_| stale())
}

fn commit(state: &Directory, request: &Request, control: &mut impl Control) -> io::Result<String> {
    state.require_private()?;
    let lock = state.lock()?;
    verify(request, control)?;
    let token = request.receipt();
    reserve(state, &lock, &token)?;
    control.guard(request)?;
    // Do the final observations after staging. Timers must still activate
    // this exact service and all install links must still be reversible.
    verify(request, control)?;
    state.verify()?;
    if !request.timely(Request::tick()) {
        return Err(stale());
    }
    // Never map any failure after dispatch to a precondition rejection.
    // A lost reply or timeout can still mean the manager queued the job.
    if let Err(error) = control.dispatch(request) {
        return Err(if error.kind() == ErrorKind::TimedOut {
            error
        } else {
            io::Error::other("service outcome uncertain")
        });
    }
    Ok(token)
}
