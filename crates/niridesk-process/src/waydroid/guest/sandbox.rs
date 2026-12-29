//! The child enters only the verified PID namespace, never Android's mount
//! namespace. It must drop *all* privilege before exec. A post-exec check
//! refuses inherited capabilities, ambient group authority, normal host PIDs
//! and any channel except the socketpair created by the outside supervisor.

use super::{Error, Guest, apply, channel, restore};
use crate::priority::boot_ms;
use rustix::{
    process::{self, DumpableBehavior, Gid, Signal, Uid},
    thread::{self, CapabilitySet, CapabilitySets},
};
use std::{
    io,
    os::{fd::AsRawFd, unix::net::UnixStream},
};

fn empty_caps() -> CapabilitySets {
    CapabilitySets {
        effective: CapabilitySet::empty(),
        permitted: CapabilitySet::empty(),
        inheritable: CapabilitySet::empty(),
    }
}

fn restrict(uid: u32) -> rustix::io::Result<()> {
    let gid = Gid::from_raw(uid);
    let uid = Uid::from_raw(uid);
    process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    thread::set_no_new_privs(true)?;
    thread::set_keep_capabilities(false)?;
    thread::set_thread_groups(&[])?;
    thread::set_thread_res_gid(gid, gid, gid)?;
    thread::set_thread_res_uid(uid, uid, uid)?;
    let none = empty_caps();
    thread::set_capabilities(None, none)?;
    // Changing credentials clears the parent-death signal and may reset dumpability.
    process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    process::set_parent_process_death_signal(Some(Signal::KILL))?;
    if process::getuid() != uid
        || process::geteuid() != uid
        || process::getgid() != gid
        || process::getegid() != gid
        || thread::capabilities(None)? != none
        || !thread::no_new_privs()?
        || process::dumpable_behavior()? != DumpableBehavior::NotDumpable
    {
        return Err(rustix::io::Errno::PERM);
    }
    Ok(())
}

// Called between fork and exec in this single-threaded helper. The error
// pipe used by std::process must remain open on exec failure. CLOEXEC on the
// entire non-stdio range handles that while sealing off every inherited fd.
pub(super) fn isolate(uid: u32, supervisor: i32) -> io::Result<()> {
    if supervisor < 3 {
        return Err(io::Error::from_raw_os_error(libc::EBADF));
    }
    // SAFETY: this child owns a private fd table. No descriptors are closed
    // until exec, and the three explicitly configured standard fds survive.
    if unsafe { libc::close_range(3, u32::MAX, libc::CLOSE_RANGE_CLOEXEC as i32) } != 0 {
        return Err(io::Error::last_os_error());
    }
    restrict(uid)?;
    // getppid() cannot identify a supervisor outside the PID namespace.
    // Close the window when changing UID may have cleared PDEATHSIG.
    let mut poll = libc::pollfd {
        fd: supervisor,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one initialized pollfd, writable for this nonblocking call.
    if unsafe { libc::poll(&raw mut poll, 1, 0) } != 0 {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    Ok(())
}

fn verify_worker() -> rustix::io::Result<u32> {
    let uid = process::getuid();
    // Ordinary exec can reset dumpability even when credentials are unchanged.
    if !(10_000..=19_999).contains(&uid.as_raw())
        || process::getppid().is_some()
        || process::geteuid() != uid
        || process::getgid().as_raw() != uid.as_raw()
        || process::getegid().as_raw() != uid.as_raw()
        || !thread::no_new_privs()?
        || thread::capabilities(None)? != empty_caps()
        || process::parent_process_death_signal()? != Some(Signal::KILL)
        || !process::getgroups()?.is_empty()
    {
        return Err(rustix::io::Errno::PERM);
    }
    process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    Ok(uid.as_raw())
}

fn supervisor_channel(socket: &UnixStream) -> bool {
    // SO_PEERCRED captures socketpair creation credentials, not the sender's
    // claimed ID. A PID in an ancestor namespace is deliberately reported as
    // zero. Use libc::ucred here because a zero PID is not a rustix::Pid.
    let mut peer = libc::ucred {
        pid: -1,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let size = size_of::<libc::ucred>() as libc::socklen_t;
    let mut len = size;
    // SAFETY: the socket is borrowed for the whole call. The fixed-size
    // credential buffer and its length are initialized and writable.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &raw mut len,
        )
    };
    result == 0 && len == size && peer.pid == 0 && peer.uid == 0
}

/// Entry into the unprivileged half. No arguments, filesystem requests,
/// inherited environment or shell command can supply a process selector.
pub fn run_guest() -> Result<(), Error> {
    let start = boot_ms();
    let uid = verify_worker().map_err(|_| Error::Denied)?;
    let socket = UnixStream::from(rustix::io::dup(io::stdin()).map_err(|_| Error::Denied)?);
    if !supervisor_channel(&socket) {
        return Err(Error::Denied);
    }
    let bytes = channel::receive(socket, start)?;
    let (rollback, steps) = channel::decode(&bytes, uid, boot_ms())?;
    if rollback {
        restore(&Guest, &steps, None)
    } else {
        apply(&Guest, &steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_local_socketpair_is_never_an_outside_supervisor() {
        let (socket, _peer) = UnixStream::pair().unwrap();
        assert!(!supervisor_channel(&socket));
    }
}
