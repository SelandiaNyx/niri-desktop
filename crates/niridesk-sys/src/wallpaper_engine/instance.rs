//! One authenticated renderer instance, shared by Stage and wallpaperd.
//! A discovered socket grants access to that session only. Teardown and
//! signals require a direct child pinned before handing it to the reaper.
//! Legacy PID files and command line fragments carry no authority here.

use std::io;
use std::process::Command;
use std::time::Duration;

use niridesk_ipc::renderer::RendererPeer;
use rustix::process::{PidfdFlags, Signal, getpid, pidfd_open, pidfd_send_signal};
use tokio::time::{Instant, sleep};

use crate::desktop_launch::ReapTicket;

pub(super) struct RendererInstance {
    peer: RendererPeer,
    launched: bool,
    termination_requested: bool,
}

impl RendererInstance {
    pub(super) fn attached(peer: RendererPeer) -> Self {
        Self {
            peer,
            launched: false,
            termination_requested: false,
        }
    }

    pub(super) fn launch(command: &mut Command) -> io::Result<Self> {
        // Reserve reaping and check kernel support before creating a child.
        // A sandbox or a low file descriptor limit may forbid pidfd_open.
        drop(pidfd_open(getpid(), PidfdFlags::empty())?);
        let ticket = ReapTicket::reserve()?;
        let mut child = command.spawn()?;
        let observed = RendererPeer::child(&child);
        let waiting = child.try_wait();
        let peer = match (observed, waiting) {
            (Ok(peer), Ok(None)) if peer.alive() => peer,
            (_, Ok(Some(_))) => return Err(io::Error::other("renderer exited before attachment")),
            (result, waiting) => {
                // No reaper has seen this Child yet. Even on fd exhaustion
                // after the probe we can roll back this unreaped spawn via
                // its exclusive Child handle. Never signal a recorded PID.
                if matches!(waiting, Ok(None)) {
                    let _ = child.kill();
                }
                ticket.watch(child);
                return Err(result
                    .err()
                    .or_else(|| waiting.err())
                    .unwrap_or_else(|| io::Error::other("renderer unavailable after launch")));
            }
        };
        ticket.watch(child);
        Ok(Self {
            peer,
            launched: true,
            termination_requested: false,
        })
    }

    pub(super) fn peer(&self) -> RendererPeer {
        self.peer.clone()
    }

    /// A managed daemon may be adopted after its owner's exit. Once the
    /// daemon accepts that protocol, only a conditional Retire may stop it.
    /// Keep launch provenance for status, never escalate a failed Retire.
    pub(super) fn disarm_signals(&mut self) {
        self.termination_requested = true;
    }

    pub(super) fn owns(&self) -> bool {
        self.launched
    }

    pub(super) fn alive(&self) -> bool {
        self.peer.alive()
    }

    fn terminate(&mut self) {
        if self.launched && !self.termination_requested && self.alive() {
            self.termination_requested = true;
            // This is the original pidfd, not a reopened numeric PID.
            let _ = pidfd_send_signal(&self.peer, Signal::TERM);
        }
    }

    async fn await_exit(&self, budget: Duration) -> bool {
        let until = Instant::now() + budget;
        while Instant::now() < until && self.alive() {
            sleep(Duration::from_millis(20)).await;
        }
        !self.alive()
    }

    /// Wait after a graceful IPC shutdown and escalate at most once.
    /// A timeout must not be reported as a successful handoff.
    pub(super) async fn finish(&mut self) -> bool {
        if !self.owns() {
            return false;
        }
        if self.await_exit(Duration::from_millis(350)).await {
            return true;
        }
        self.terminate();
        self.await_exit(Duration::from_millis(200)).await
    }
}

impl Drop for RendererInstance {
    fn drop(&mut self) {
        // Covers cancellation during startup or shutdown and session drops.
        // An external service is always left exactly as we found it.
        self.terminate();
    }
}

pub(super) fn missing_socket(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}
