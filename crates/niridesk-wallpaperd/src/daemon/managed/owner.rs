//! Lifetime of a Shell-owned renderer. Only a kernel-confirmed exit can
//! release an owner. Cancel speculative frames and release the decoders on
//! the Wayland thread, retaining the last committed textures for a later
//! explicit handoff. Standalone instances have no owner to watch.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};

use super::{DaemonApp, Session};
use crate::ipc::MediaKind;

/// A bad descriptor is not evidence of exit. Stop the local service via
/// its ordinary teardown rather than handing authority to another caller
/// or repeatedly polling an invalid descriptor.
fn confirm_exit(events: i16) -> io::Result<()> {
    if events & (libc::POLLERR | libc::POLLNVAL) != 0
        || events & (libc::POLLIN | libc::POLLHUP) == 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

impl Session {
    fn freeze(&mut self) -> bool {
        if self.owner.take().is_none() {
            return false;
        }
        self.frozen = true;
        self.speaker = None;
        true
    }
}

impl DaemonApp {
    pub(in crate::daemon) fn owner_fd(&self) -> Option<BorrowedFd<'_>> {
        Some(self.managed.as_ref()?.owner.as_ref()?.as_fd())
    }

    /// The poll call and this method run consecutively on the same
    /// thread. No command, including Claim, can replace the polled owner.
    pub(in crate::daemon) fn owner_woke(&mut self, events: i16) -> io::Result<()> {
        confirm_exit(events)?;
        self.freeze_on_exit();
        Ok(())
    }

    /// Commands already waiting in the channel may predate the poll.
    /// Never let a claimant install itself over a dead, audible owner.
    pub(in crate::daemon) fn check_owner_exit(&mut self) {
        if self
            .managed
            .as_ref()
            .and_then(|s| s.owner.as_ref())
            .is_some_and(|peer| peer.exited())
        {
            self.freeze_on_exit();
        }
    }

    /// An installed revision can outlive every output it was drawn on.
    /// Retire only when both the owner and the last reusable frame have
    /// disappeared. A live owner may still wait for its monitor to return.
    pub(in crate::daemon) fn retire_empty_orphan(&mut self) {
        let Some(session) = self.managed.as_ref() else {
            return;
        };
        if session.owner.is_none()
            && (session.state.installed.is_none()
                || !self.outputs.values().any(|out| {
                    !out.closed
                        && out.active_path.is_some()
                        && out.renderer.as_ref().is_some_and(|r| r.has_curr_frame())
                }))
        {
            self.should_shutdown = true;
        }
    }

    fn freeze_on_exit(&mut self) {
        let Some(session) = self.managed.as_mut() else {
            return;
        };
        if !session.freeze() {
            return;
        }
        self.cancel_reservation(false);
        self.retire_empty_orphan();
        if self.should_shutdown {
            return;
        }

        // Queue silence on all tracks before releasing any one decoder.
        // libmpv setters are asynchronous, so a pause alone is insufficient:
        // teardown must also close the audio device and worker threads.
        for out in self.outputs.values_mut() {
            if let Some(player) = out.mpv.as_mut() {
                let _ = player.set_audio(true, out.volume);
                let _ = player.set_paused(true);
            }
        }
        for out in self.outputs.values_mut() {
            if out.media_kind == Some(MediaKind::Video) {
                out.muted = true;
                out.paused = true;
            }
            if out.crossfade.uses_previous_snapshot() {
                out.crossfade.cancel();
                out.needs_redraw = true;
            }
            let player = out.mpv.take();
            out.release_player(player, &mut self.egl);
        }
        // With no owner fd, pending reservation or player callbacks the
        // regular event loop sleeps until Wayland, IPC or a signal wakes it.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::{ManagedChange, ManagedRequest, RendererPeer};

    #[tokio::test]
    async fn a_claim_alone_never_reactivates_the_last_owners_player() {
        let (stream, _other) = tokio::net::UnixStream::pair().unwrap();
        let Ok(peer) = RendererPeer::accepted(&stream) else {
            // Older kernels cannot authorize managed sessions.
            return;
        };
        let mut session = Session::new(peer.clone());
        let empty = ManagedRequest::Claim {
            expected: session.state,
        };
        assert!(!session.can_control(Some(&peer)));
        let mut orphan = Session::new(peer.clone());
        assert!(orphan.freeze());
        assert!(!orphan.permits(&empty, Some(&peer)));

        for change in [
            ManagedChange::Begin,
            ManagedChange::Display,
            ManagedChange::Commit,
        ] {
            session.state = session.state.advance(change).unwrap();
        }
        session.speaker = Some(1);
        assert!(session.can_control(Some(&peer)));
        assert!(!session.can_control(None));
        let claim = ManagedRequest::Claim {
            expected: session.state,
        };
        assert!(session.freeze());
        assert!(!session.freeze());
        assert!(session.owner.is_none() && session.speaker.is_none());
        assert!(!session.can_control(Some(&peer)));
        assert!(!session.permits(&empty, Some(&peer)));
        assert!(!session.permits(&claim, None));
        assert!(session.permits(&claim, Some(&peer)));
        assert!(!session.permits(
            &ManagedRequest::Retire {
                expected: session.state
            },
            Some(&peer)
        ));

        session.state = claim.reply().unwrap();
        session.owner = Some(peer.clone());
        assert!(session.permits(
            &ManagedRequest::Retire {
                expected: session.state
            },
            Some(&peer)
        ));
        assert!(!session.permits(&claim, Some(&peer)));
        assert!(!session.can_control(Some(&peer)));
    }

    #[test]
    fn only_positive_pidfd_events_can_release_an_owner() {
        for events in [libc::POLLIN, libc::POLLHUP, libc::POLLIN | libc::POLLHUP] {
            assert!(confirm_exit(events).is_ok());
        }
        for events in [
            0,
            libc::POLLOUT,
            libc::POLLERR,
            libc::POLLNVAL,
            libc::POLLIN | libc::POLLERR,
        ] {
            assert_eq!(
                confirm_exit(events).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}
