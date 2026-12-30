//! Optional Shell-owned video sessions. Ordinary daemons keep their old
//! wire contract. The Wayland thread checks the live caller and exact
//! revision before every mutation, owns a bounded presentation reservation
//! and tears down EGL only through the normal daemon exit path.

mod backup;
mod playback;
mod reservation;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use niridesk_ipc::renderer::RendererPeer;

use super::DaemonApp;
use crate::ipc::{
    IpcRequest, IpcResponse, ManagedChange, ManagedPhase, ManagedRequest, ManagedState,
    WallpaperEvent,
};
pub(super) use reservation::Pending;

/// An empty, never-used process should not leave a background role after
/// the initiating Shell crashed or could not establish a managed channel.
const EMPTY_LIFETIME: Duration = Duration::from_secs(6);
const FAILED_LIFETIME: Duration = Duration::from_millis(900);

pub(super) struct Session {
    owner: RendererPeer,
    state: ManagedState,
    empty_until: Option<Instant>,
}

impl Session {
    pub(super) fn new(owner: RendererPeer) -> Self {
        Self {
            owner,
            state: ManagedState::initial(std::process::id()),
            empty_until: Some(Instant::now() + EMPTY_LIFETIME),
        }
    }

    fn owns(&self, caller: Option<&RendererPeer>) -> bool {
        caller.is_some_and(|peer| peer.alive() && self.owner.verify(peer.pid()).is_ok())
    }

    fn permits(&self, request: &ManagedRequest, caller: Option<&RendererPeer>) -> bool {
        let Some(expected) = request.expected() else {
            return true;
        };
        if self.state != expected
            || request.reply().is_none()
            || (self.state.installed.is_none()
                && matches!(
                    self.state.phase,
                    ManagedPhase::Failed | ManagedPhase::Unconfirmed
                )
                && !matches!(request, ManagedRequest::Retire { .. }))
        {
            return false;
        }
        self.owns(caller)
            || (matches!(request, ManagedRequest::Claim { .. })
                && self.state.installed.is_some()
                && self.owner.exited()
                && caller.is_some_and(RendererPeer::alive))
    }
}

pub(super) fn refused() -> IpcResponse {
    IpcResponse::Error {
        message: "renderer state or ownership changed".into(),
    }
}

impl DaemonApp {
    /// Read-only discovery remains available. Generic Load and Shutdown
    /// would bypass the generation check, including during a stream change.
    pub(super) fn allow_command(&self, req: &IpcRequest, caller: Option<&RendererPeer>) -> bool {
        let Some(session) = self.managed.as_ref() else {
            return !matches!(req, IpcRequest::Managed { .. });
        };
        match req {
            IpcRequest::Managed { request } => session.permits(request, caller),
            IpcRequest::Status | IpcRequest::Ping | IpcRequest::Subscribe => true,
            IpcRequest::Shutdown | IpcRequest::Load(_) => false,
            _ => {
                session.owns(caller)
                    && session.state.installed.is_some()
                    && !session.state.pending()
            }
        }
    }

    pub(super) fn manage(
        &mut self,
        request: ManagedRequest,
        caller: Option<&RendererPeer>,
    ) -> IpcResponse {
        let Some(session) = self.managed.as_ref() else {
            return refused();
        };
        if matches!(request, ManagedRequest::Inspect) {
            return IpcResponse::Managed {
                state: session.state,
            };
        }
        let Some(next) = request.reply() else {
            return refused();
        };
        // The command router has just validated the caller and expected
        // state on this same thread. No intervening queue turn is allowed.
        match request {
            ManagedRequest::Claim { .. } => {
                let (Some(session), Some(peer)) = (self.managed.as_mut(), caller) else {
                    return refused();
                };
                session.owner = peer.clone();
                session.state = next;
            }
            ManagedRequest::Prepare { targets, load, .. } => {
                if !self.reserve(next, targets, *load) {
                    return refused();
                }
            }
            ManagedRequest::Commit { .. } => {
                if !self.commit_reservation(next) {
                    return refused();
                }
            }
            ManagedRequest::Abort { .. } => self.cancel_reservation(false),
            ManagedRequest::Retire { .. } => {
                self.should_shutdown = true;
                let _ = self.event_tx.send(WallpaperEvent::ShuttingDown);
            }
            ManagedRequest::Inspect => return refused(),
        }
        IpcResponse::Managed { state: next }
    }

    pub(super) fn reserved(&self, key: u32) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.slots.contains_key(&key))
    }

    pub(super) fn cancel_for_output(&mut self, key: u32) {
        if self.reserved(key) {
            self.cancel_reservation(false);
        }
    }

    pub(super) fn expire_reservation(&mut self) {
        let now = Instant::now();
        if self.pending.as_ref().is_some_and(|p| now >= p.until)
            || (self.pending.is_some() && self.managed.as_ref().is_some_and(|s| s.owner.exited()))
        {
            self.cancel_reservation(false);
        }
        if self
            .managed
            .as_ref()
            .and_then(|s| s.empty_until)
            .is_some_and(|end| now >= end)
        {
            self.should_shutdown = true;
        }
    }

    /// No timer remains armed for an installed video. A pending operation
    /// still expires when the compositor throttles all background frames.
    pub(super) fn managed_timeout(&self, normal: i32) -> i32 {
        let deadline = self
            .pending
            .as_ref()
            .map(|p| p.until)
            .or_else(|| self.managed.as_ref().and_then(|s| s.empty_until));
        let Some(deadline) = deadline else {
            return normal;
        };
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, i32::MAX as u128) as i32;
        if normal < 0 {
            remaining
        } else {
            normal.min(remaining)
        }
    }

    pub(super) fn note_frame(&mut self, key: u32) {
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        let Some(slot) = pending.slots.get_mut(&key) else {
            return;
        };
        slot.receipt.frame_done();
        if pending.slots.values().all(|slot| slot.receipt.displayed())
            && let Some(session) = self.managed.as_mut()
            && session.state.revision == pending.revision
            && session.state.phase == ManagedPhase::Loading
            && let Some(next) = session.state.advance(ManagedChange::Display)
        {
            session.state = next;
        }
    }
}
