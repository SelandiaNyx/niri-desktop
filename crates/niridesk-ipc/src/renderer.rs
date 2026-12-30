//! Pin a connected Stage or wallpaperd peer for the lifetime of one session.
//! The socket name may be rebound and a numeric PID may be recycled. Match
//! both the connected credentials and a still-live Linux pidfd before writes.
//! Observing a peer never confers permission to shut it down or signal it.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, getppid, pidfd_open};
use tokio::net::UnixStream;

#[derive(Clone, Debug)]
pub struct RendererPeer {
    pid: u32,
    fd: Arc<OwnedFd>,
}

impl RendererPeer {
    /// Pin a child while the caller still owns its unreaped process handle.
    /// For a server discovered by name use `connect` and require a matched
    /// Ping reply before retaining the resulting peer.
    pub fn child(child: &std::process::Child) -> io::Result<Self> {
        Self::pin(child.id())
    }

    /// The dedicated renderer must be launched directly by its owner.
    /// A process already reparented to init cannot reserve a session.
    pub fn parent() -> io::Result<Self> {
        let parent = getppid().ok_or_else(changed)?;
        let peer = Self::pin(parent.as_raw_pid() as u32)?;
        if getppid() != Some(parent) || !peer.alive() {
            return Err(changed());
        }
        Ok(peer)
    }

    /// Obtain the client process associated with the original connection.
    /// A queued socket may outlive its creator. Reopening a numeric PID at
    /// accept time would allow a different process to inherit authority.
    /// A kernel without SO_PEERPIDFD cannot grant managed operations.
    pub fn accepted(stream: &UnixStream) -> io::Result<Self> {
        let cred = stream.peer_cred()?;
        let pid = cred
            .pid()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(changed)?;
        if pid <= 1 || cred.uid() != niridesk_fs::effective_uid() {
            return Err(changed());
        }
        let mut descriptor: libc::c_int = -1;
        let mut len = size_of_val(&descriptor) as libc::socklen_t;
        // SAFETY: stream remains borrowed. descriptor and len are writable,
        // correctly sized and aligned for this Linux socket option.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERPIDFD,
                (&raw mut descriptor).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if descriptor < 0 || len as usize != size_of_val(&descriptor) {
            return Err(changed());
        }
        // SAFETY: successful SO_PEERPIDFD returns a fresh descriptor
        // owned exclusively by this caller. Transfer ownership once.
        let fd = unsafe { OwnedFd::from_raw_fd(descriptor) };
        let peer = Self {
            pid,
            fd: Arc::new(fd),
        };
        peer.verify(pid)?;
        Ok(peer)
    }

    fn pin(pid: u32) -> io::Result<Self> {
        let id = i32::try_from(pid)
            .ok()
            .filter(|&n| n > 1)
            .and_then(Pid::from_raw)
            .ok_or_else(changed)?;
        let fd = pidfd_open(id, PidfdFlags::empty())?;
        Ok(Self {
            pid,
            fd: Arc::new(fd),
        })
    }

    /// Verify the actual endpoint after connecting, before transmitting
    /// anything (including subscription requests). A replaced process with
    /// the old numeric PID cannot keep its predecessor's pidfd alive.
    pub async fn connect(socket: &Path, expected: Option<&Self>) -> io::Result<(UnixStream, Self)> {
        let stream = UnixStream::connect(socket).await?;
        let cred = stream.peer_cred()?;
        if cred.uid() != niridesk_fs::effective_uid() {
            return Err(changed());
        }
        let pid = cred
            .pid()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(changed)?;
        let peer = match expected {
            Some(peer) => peer.clone(),
            None => Self::pin(pid)?,
        };
        peer.verify(pid)?;
        Ok((stream, peer))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn verify(&self, reported_pid: u32) -> io::Result<()> {
        if reported_pid == self.pid && self.alive() {
            Ok(())
        } else {
            Err(changed())
        }
    }

    /// Only positive exit evidence permits ownership transfer. An
    /// interrupted or otherwise failed poll grants no such permission.
    pub fn exited(&self) -> bool {
        let mut fds = [PollFd::new(self, PollFlags::IN)];
        matches!(poll(&mut fds, Some(&Timespec::default())), Ok(1))
            && fds[0].revents().intersects(PollFlags::IN | PollFlags::HUP)
    }

    /// Non-blocking readiness probe. A pidfd becomes readable at exit,
    /// before the child is reaped. A failed probe cannot authorize a write.
    pub fn alive(&self) -> bool {
        let mut fds = [PollFd::new(self, PollFlags::IN)];
        matches!(poll(&mut fds, Some(&Timespec::default())), Ok(0))
    }
}

impl AsFd for RendererPeer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "renderer process identity changed",
    )
}
