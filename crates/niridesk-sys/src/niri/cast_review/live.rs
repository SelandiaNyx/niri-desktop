//! Bind Shell shortcuts to the exact EventStream connection and its first
//! complete CastsChanged snapshot. A disconnect revokes all outstanding
//! plans, even if the next compositor reports the same numeric identifiers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{CastIssue, CastReview, NiriClient, Socket};
use crate::niri::NiriLiveState;

/// Public only as an opaque part of NiriLiveState. Socket paths, private
/// metadata and file descriptors must never appear in formatter output.
#[derive(Clone)]
pub struct CastOrigin {
    socket: Arc<Socket>,
    connected: Arc<AtomicBool>,
    synchronized: Option<Arc<AtomicBool>>,
}

impl std::fmt::Debug for CastOrigin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CastOrigin")
            .field("ready", &self.ready())
            .finish_non_exhaustive()
    }
}

impl PartialEq for CastOrigin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.socket, &other.socket)
            && match (&self.synchronized, &other.synchronized) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
}

impl CastOrigin {
    fn ready(&self) -> bool {
        self.connected.load(Ordering::Acquire)
            && self
                .synchronized
                .as_ref()
                .is_some_and(|value| value.load(Ordering::Acquire))
    }

    pub(in crate::niri) fn initial(&mut self, complete: bool) {
        if !complete {
            self.invalidate();
        } else if self.synchronized.is_none() {
            self.synchronized = Some(Arc::new(AtomicBool::new(true)));
        }
    }

    pub(in crate::niri) fn invalidate(&mut self) {
        if let Some(sync) = self.synchronized.take() {
            sync.store(false, Ordering::Release);
        }
    }
}

/// The event reader owns the only lifetime guard. Cancellation also runs
/// Drop, so an event queued on GTK cannot keep its old authorization alive.
pub(in crate::niri) struct CastConnection(pub(in crate::niri) CastOrigin);

impl CastConnection {
    pub(in crate::niri) async fn pin(client: &NiriClient) -> Option<Self> {
        let path = std::env::var_os("NIRI_SOCKET")?;
        if client.socket_path().as_os_str() != path {
            return None;
        }
        Some(Self::new(Socket::pin(path.into()).await.ok()?))
    }

    pub(super) fn new(socket: Arc<Socket>) -> Self {
        Self(CastOrigin {
            socket,
            connected: Arc::new(AtomicBool::new(true)),
            synchronized: None,
        })
    }

    pub(in crate::niri) fn client(&self) -> NiriClient {
        self.0.socket.client()
    }
}

impl Drop for CastConnection {
    fn drop(&mut self) {
        self.0.connected.store(false, Ordering::Release);
    }
}

impl NiriLiveState {
    pub(in crate::niri) fn invalidate_casts(&mut self) {
        if let Some(source) = &mut self.cast_origin {
            source.invalidate();
        }
    }

    pub fn review_casts(&self) -> Result<CastReview, CastIssue> {
        let source = self.cast_origin.as_ref().ok_or(CastIssue::Unavailable)?;
        if !self.connected || !source.connected.load(Ordering::Acquire) {
            return Err(CastIssue::Unavailable);
        }
        if !source.ready() || self.casts.len() > 128 {
            return Err(CastIssue::Changed);
        }
        let streams = self.casts_sorted().into_iter().cloned().collect::<Vec<_>>();
        Ok(CastReview {
            socket: Arc::clone(&source.socket),
            streams: streams.into(),
            origin: Some(source.clone()),
        })
    }
}

impl CastReview {
    pub(super) fn check_feed(&self) -> Result<(), CastIssue> {
        if self.origin.as_ref().is_none_or(CastOrigin::ready) {
            Ok(())
        } else {
            Err(CastIssue::Changed)
        }
    }

    /// Emergency stop remains one action. Stop each supported session once,
    /// check for new or unsupported streams and never claim total success
    /// if a participant remains. There is no safe automatic restart.
    pub async fn stop_all(self) -> Result<usize, CastIssue> {
        self.check_feed()?;
        let mut completed = 0;
        let mut attempted = 0;
        for session in self.sessions() {
            let Ok(plan) = self.prepare_stop(session[0].session_id) else {
                continue;
            };
            attempted += 1;
            if plan.apply().await.is_ok() {
                completed += 1;
            }
        }
        if attempted == 0 {
            return Err(CastIssue::Unsupported);
        }
        let after = super::inventory(&self.socket)
            .await
            .map_err(|_| CastIssue::Unverified)?;
        if !after.is_empty() || completed != attempted || self.check_feed().is_err() {
            return Err(CastIssue::Unverified);
        }
        Ok(completed)
    }
}
