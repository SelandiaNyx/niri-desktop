//! Detached user applications share a scope contract, a checked pre-exec
//! policy and a single exit watcher. This module accepts already validated
//! commands, never raw shell text. Call on a worker. Administrative helpers,
//! probes and installers have different lifetimes and must never enter here.

mod affinity;
mod reaper;
// Long-lived native renderers use the same exit watcher. A ticket only
// reaps a child handle. It grants no permission to signal that process.
pub(crate) use reaper::Ticket as ReapTicket;
#[cfg(test)]
mod tests;

use std::{
    env,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{fs::FileTypeExt, net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| {
        let path = Path::new(&dir);
        path.is_absolute()
            && path
                .join("systemd/private")
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket())
    })
}

/// The manager must receive literal argv (including dollars in paths and
/// application arguments). Scope descriptions otherwise expose arbitrary
/// command arguments in system management interfaces.
const SCOPE: &[&str] = &[
    "--user",
    "--scope",
    "--slice=app.slice",
    "--quiet",
    "--collect",
    "--expand-environment=no",
    "--description=NiriDesk",
    "--",
];

pub(crate) fn scope_args(target: String, rest: Vec<String>) -> Vec<String> {
    SCOPE
        .iter()
        .map(|s| s.to_string())
        .chain(std::iter::once(target))
        .chain(rest)
        .collect()
}

pub(crate) fn split_scope(args: &[String]) -> Option<(&[String], &str, &[String])> {
    let flags = args.get(..SCOPE.len())?;
    if flags != SCOPE {
        return None;
    }
    let (program, rest) = args.get(SCOPE.len()..)?.split_first()?;
    Some((flags, program, rest))
}

pub(crate) struct Spawned {
    pub pid: u32,
    pub cpu_fallback: bool,
}

pub(crate) fn spawn(mut cmd: Command, cpus: Option<&[u32]>) -> io::Result<Spawned> {
    let ticket = reaper::Ticket::reserve()?;
    let requested = cpus.filter(|list| !list.is_empty());
    let mask = requested
        .filter(|ids| ids.iter().all(|&id| id < libc::CPU_SETSIZE as u32))
        .and_then(|ids| crate::system_ops::build_libc_cpu_set(ids).ok());
    let sockets = mask.as_ref().map(|_| UnixStream::pair()).transpose()?;
    let fd = sockets.as_ref().map(|(_, tx)| tx.as_raw_fd());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: Only async-signal-safe libc calls run between fork and exec.
    // The command and sender never escape this scope, fd remains open for
    // the entire spawn. The receiver is non-blocking even after exec.
    unsafe {
        cmd.pre_exec(move || affinity::prepare(mask.as_ref(), fd));
    }
    let child = cmd.spawn()?;
    let pid = child.id();
    ticket.watch(child);
    // Never report a post-exec bookkeeping problem as a failed launch:
    // retrying could open the same document twice.
    let cpu_fallback = if let Some((mut rx, _tx)) = sockets {
        let mut byte = [0];
        !(rx.set_nonblocking(true).is_ok() && rx.read_exact(&mut byte).is_ok() && byte[0] == 1)
    } else {
        requested.is_some()
    };
    Ok(Spawned { pid, cpu_fallback })
}
