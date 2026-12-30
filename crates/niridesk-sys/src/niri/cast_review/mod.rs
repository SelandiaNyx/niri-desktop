//! Reviewed Niri sharing changes. Stop one PipeWire session, or change every
//! dynamic stream, including paused ones. These are separate scopes. Neither
//! grants nor revokes remote input permissions. The compositor has no atomic
//! compare-and-act API, so recheck just before sending and verify the result.
//! Never retry a write or restore an old shared target automatically.

mod choices;
mod live;
pub(in crate::niri) mod socket;
#[cfg(test)]
mod tests;

use choices::Identity;
pub use choices::{CastChoice, ChoiceKind, ChoiceLabel};
pub(in crate::niri) use live::CastConnection;
pub use live::CastOrigin;
use socket::Socket;

use super::{NiriCast, NiriCastKind, NiriCastTarget, NiriClient, NiriError};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, timeout};

/// Deliberately lossy. Do not expose raw compositor errors, titles or
/// response bodies to loggers, desktop notifications or command history.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CastIssue {
    Unavailable,
    Unsupported,
    Changed,
    Rejected,
    Unverified,
}

fn read_error(error: NiriError) -> CastIssue {
    match error {
        NiriError::Compositor(_) | NiriError::Json(_) | NiriError::UnexpectedResponse(_) => {
            CastIssue::Unsupported
        }
        _ => CastIssue::Unavailable,
    }
}

#[derive(Clone)]
pub struct CastReview {
    socket: Arc<Socket>,
    streams: Arc<[NiriCast]>,
    origin: Option<CastOrigin>,
}

enum Edit {
    Stop(u64),
    Clear,
    Share(Identity),
}

pub struct CastPlan {
    source: CastReview,
    edit: Edit,
}

fn dynamic(cast: &&NiriCast) -> bool {
    cast.is_dynamic_target
}

fn supported(cast: &NiriCast) -> bool {
    cast.kind == NiriCastKind::PipeWire
        && match &cast.target {
            NiriCastTarget::Output { name } => choices::valid_connector(name),
            NiriCastTarget::Window { .. } | NiriCastTarget::Nothing {} => true,
            NiriCastTarget::Other => false,
        }
}

/// Forward-compatible defaults in the desktop event model keep the rail
/// usable on old compositors. They are unsafe for authorizing a global
/// retarget: a missing dynamic flag could hide a stream from the preview.
async fn inventory(socket: &Arc<Socket>) -> Result<Arc<[NiriCast]>, CastIssue> {
    socket.check().await?;
    let mut response = socket
        .client()
        .request_raw(&serde_json::json!("Casts"))
        .await
        .map_err(read_error)?;
    let value = response.get_mut("Casts").ok_or(CastIssue::Unsupported)?;
    let entries = value.as_array().ok_or(CastIssue::Unsupported)?;
    if entries.len() > 128
        || entries.iter().any(|entry| {
            !["kind", "target", "is_dynamic_target", "is_active"]
                .iter()
                .all(|key| entry.get(key).is_some())
        })
    {
        return Err(CastIssue::Unsupported);
    }
    let mut streams: Vec<NiriCast> =
        serde_json::from_value(value.take()).map_err(|_| CastIssue::Unsupported)?;
    let mut ids = HashSet::new();
    if streams.iter().any(|item| !ids.insert(item.stream_id)) {
        return Err(CastIssue::Unsupported);
    }
    streams.sort_by_key(|item| (item.session_id, item.stream_id));
    socket.check().await?;
    Ok(streams.into())
}

impl CastReview {
    pub async fn load() -> Result<Self, CastIssue> {
        let path = std::env::var_os("NIRI_SOCKET").ok_or(CastIssue::Unavailable)?;
        Self::open(PathBuf::from(path)).await
    }

    async fn open(path: PathBuf) -> Result<Self, CastIssue> {
        let socket = Socket::pin(path).await?;
        let streams = inventory(&socket).await?;
        Ok(Self {
            socket,
            streams,
            origin: None,
        })
    }

    pub fn streams(&self) -> &[NiriCast] {
        &self.streams
    }

    pub fn sessions(&self) -> impl Iterator<Item = &[NiriCast]> {
        self.streams.chunk_by(|a, b| a.session_id == b.session_id)
    }

    /// (Affected sessions, affected streams). Mixed sessions can have
    /// fixed siblings, which remain unchanged by a retarget.
    pub fn dynamic_scope(&self) -> (usize, usize) {
        let groups = self
            .sessions()
            .filter(|rows| rows.iter().any(|item| item.is_dynamic_target))
            .count();
        (groups, self.streams.iter().filter(dynamic).count())
    }

    pub fn can_switch(&self) -> bool {
        let mut rows = self.streams.iter().filter(dynamic).peekable();
        rows.peek().is_some() && rows.all(supported)
    }

    pub fn prepare_clear(&self) -> Result<CastPlan, CastIssue> {
        if !self.can_switch() {
            return Err(CastIssue::Unsupported);
        }
        Ok(CastPlan {
            source: self.clone(),
            edit: Edit::Clear,
        })
    }

    pub fn prepare_stop(&self, session_id: u64) -> Result<CastPlan, CastIssue> {
        let session = self
            .sessions()
            .find(|rows| rows[0].session_id == session_id)
            .ok_or(CastIssue::Changed)?;
        if !session.iter().all(supported) {
            return Err(CastIssue::Unsupported);
        }
        Ok(CastPlan {
            source: self.clone(),
            edit: Edit::Stop(session_id),
        })
    }
}

impl CastPlan {
    fn same_scope(&self, current: &[NiriCast]) -> bool {
        let relevant = |row: &&NiriCast| match &self.edit {
            Edit::Stop(id) => row.session_id == *id,
            _ => row.is_dynamic_target,
        };
        self.source
            .streams
            .iter()
            .filter(relevant)
            .eq(current.iter().filter(relevant))
    }

    fn verified(&self, current: &[NiriCast]) -> bool {
        let target = match &self.edit {
            Edit::Stop(id) => return current.iter().all(|row| row.session_id != *id),
            Edit::Clear => NiriCastTarget::Nothing {},
            Edit::Share(identity) => identity.target(),
        };
        let before = self.source.streams.iter().filter(dynamic);
        let mut after = current.iter().filter(dynamic);
        for old in before {
            let Some(new) = after.next() else {
                return false;
            };
            // Activity may toggle as streams pause or resume. Verify every
            // identity, not just the count or the first active stream.
            // A newly requested Niri dynamic stream is visible before its
            // first target. It acquires a PipeWire node only after the first
            // selection. Wait for that node, but never accept a replacement
            // for an already observed node (or a new one during a clear).
            let node_matches = match (&self.edit, old.pw_node_id) {
                (Edit::Share(_), None)
                    if !old.is_active
                        && old.kind == NiriCastKind::PipeWire
                        && matches!(old.target, NiriCastTarget::Nothing {}) =>
                {
                    new.pw_node_id.is_some_and(|id| id != u32::MAX)
                }
                _ => old.pw_node_id == new.pw_node_id,
            };
            if old.stream_id != new.stream_id
                || old.session_id != new.session_id
                || old.pid != new.pid
                || old.kind != new.kind
                || !node_matches
                || new.target != target
            {
                return false;
            }
        }
        after.next().is_none()
    }

    async fn preflight(&self) -> Result<(), CastIssue> {
        self.source.check_feed()?;
        self.source.socket.check().await?;
        if let Edit::Share(target) = &self.edit {
            target.check(&self.source.socket.client()).await?;
        }
        let fresh = inventory(&self.source.socket).await?;
        self.same_scope(&fresh)
            .then_some(())
            .ok_or(CastIssue::Changed)
    }

    async fn commit(&self) -> Result<(), CastIssue> {
        self.source.check_feed()?;
        let client = self.source.socket.client();
        let response = match &self.edit {
            Edit::Stop(id) => client.stop_cast(*id).await,
            Edit::Clear => client.clear_dynamic_cast_target().await,
            Edit::Share(Identity::Window { id, .. }) => {
                client.set_dynamic_cast_window(Some(*id)).await
            }
            Edit::Share(Identity::Output { name, .. }) => {
                client.set_dynamic_cast_monitor(Some(name.clone())).await
            }
        };
        // "Handled" acknowledges dispatch. It can also mean a vanished
        // target was ignored. Never treat the acknowledgement as success.
        response.map_err(|error| match error {
            NiriError::Compositor(_) => CastIssue::Rejected,
            _ => CastIssue::Unverified,
        })?;
        for attempt in 0..3 {
            if attempt > 0 {
                sleep(Duration::from_millis(35)).await;
            }
            let current = inventory(&self.source.socket)
                .await
                .map_err(|_| CastIssue::Unverified)?;
            if self.verified(&current) {
                if let Edit::Share(target) = &self.edit {
                    target
                        .check(&client)
                        .await
                        .map_err(|_| CastIssue::Unverified)?;
                    self.source
                        .socket
                        .check()
                        .await
                        .map_err(|_| CastIssue::Unverified)?;
                }
                return self.source.check_feed().map_err(|_| CastIssue::Unverified);
            }
        }
        Err(CastIssue::Unverified)
    }

    pub async fn apply(self) -> Result<(), CastIssue> {
        timeout(Duration::from_secs(3), self.preflight())
            .await
            .map_err(|_| CastIssue::Unavailable)??;
        timeout(Duration::from_secs(3), self.commit())
            .await
            .map_err(|_| CastIssue::Unverified)?
    }
}
