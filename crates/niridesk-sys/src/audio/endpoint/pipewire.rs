//! A command is allowed to contact only the verified local server. A bare
//! remote name can fall back to the system runtime directory. Pin the
//! filesystem socket with O_PATH and pass its absolute descriptor path
//! instead. This neither connects during discovery nor starts a daemon.
//! A service manager may retain the same listener across a restart, so a
//! caller must also recheck the server lease before trusting a readback.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;

use rustix::fs::{self, Mode, OFlags};
use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
use tokio::process::Command;

use super::{Lease, Protocol, active, effective_uid, id, trusted_executable};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct PipeWireServer(Lease);

impl PipeWireServer {
    pub(crate) async fn current() -> io::Result<Self> {
        tokio::task::spawn_blocking(|| active(Protocol::PipeWire).map(Self))
            .await
            .map_err(io::Error::other)?
    }

    pub(in crate::audio) async fn metadata(&self) -> io::Result<Command> {
        let server = self.clone();
        tokio::task::spawn_blocking(move || server.command("pw-metadata"))
            .await
            .map_err(io::Error::other)?
    }

    fn command(&self, tool: &'static str) -> io::Result<Command> {
        let lease = &self.0;
        let mut cmd = sanitized_tokio_command(tool, SessionEnvScope::UserBus)?;
        let fd = pin(&lease.path, lease.socket)?;
        if !trusted_executable(Path::new(cmd.as_std().get_program()))
            || Protocol::PipeWire.path().as_ref() != Some(&lease.path)
            || !lease.live(effective_uid())
        {
            return Err(io::ErrorKind::NotConnected.into());
        }
        cmd.env(
            "PIPEWIRE_RUNTIME_DIR",
            lease.path.parent().ok_or(io::ErrorKind::InvalidInput)?,
        )
        .env("PIPEWIRE_REMOTE", descriptor_name(&fd));
        // SAFETY: This closure owns the live O_PATH descriptor, away from
        // stdin/out/err. Only the child clears CLOEXEC, using async-signal-safe
        // fcntl with no allocations, locks or references to other threads.
        unsafe {
            cmd.pre_exec(move || fcntl_setfd(&fd, FdFlags::empty()).map_err(io::Error::from));
        }
        Ok(cmd)
    }
}

fn descriptor_name(fd: &OwnedFd) -> String {
    format!("/proc/self/fd/{}", fd.as_raw_fd())
}

pub(super) fn pin(path: &Path, expected: (u64, u64)) -> io::Result<OwnedFd> {
    let file = File::from(fs::openat2(
        fs::CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
        fs::ResolveFlags::NO_SYMLINKS,
    )?);
    let meta = file.metadata()?;
    if !meta.file_type().is_socket() || meta.uid() != effective_uid() || id(&meta) != expected {
        return Err(io::ErrorKind::NotConnected.into());
    }
    // Leave fd 0..2 available even in sessions launched without stdio.
    Ok(fcntl_dupfd_cloexec(&file, 3)?)
}

impl PipeWireServer {
    pub(crate) async fn diagnostic(&self, tool: &'static str) -> io::Result<Command> {
        // Only diagnostics are exposed here. A clock write needs the server
        // identity retained by the reviewed request, even after a page change.
        if !matches!(tool, "pw-dump" | "pw-top") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let server = self.clone();
        tokio::task::spawn_blocking(move || server.command(tool))
            .await
            .map_err(io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::{UnixListener, UnixStream};

    #[test]
    fn inherited_address_stays_on_the_reviewed_socket_after_replacement() {
        let root = crate::system_ops::create_unique_stage_dir("audio-pin").unwrap();
        let dir = File::open(&root.0).unwrap();
        let short = format!("/proc/self/fd/{}/sound", dir.as_raw_fd());
        let path = root.0.join("sound");
        let first = UnixListener::bind(&short).unwrap();
        let identity = id(&std::fs::symlink_metadata(&path).unwrap());
        let fd = pin(&path, identity).unwrap();
        assert!(
            rustix::io::fcntl_getfd(&fd)
                .unwrap()
                .contains(FdFlags::CLOEXEC)
        );
        let alias = root.0.join("link");
        symlink(&path, &alias).unwrap();
        assert!(pin(&alias, identity).is_err());
        std::fs::rename(&path, root.0.join("old")).unwrap();
        let second = UnixListener::bind(&short).unwrap();
        assert!(pin(&path, identity).is_err());
        first.set_nonblocking(true).unwrap();
        second.set_nonblocking(true).unwrap();
        let client = UnixStream::connect(descriptor_name(&fd)).unwrap();
        let _accepted = first.accept().unwrap();
        assert_eq!(
            second.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(client);
    }
}
