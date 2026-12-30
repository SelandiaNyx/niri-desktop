//! Session-only workspace names. Address a verified workspace ID on one
//! pinned Niri socket. A Handled response also covers a duplicate or missing
//! name, so success requires readback. No reload actions or KDL writes here.

use super::{
    NiriClient, NiriWorkspace, WorkspaceReference, cast_review::socket::Socket, managed_leaf,
};
use crate::workspaces_config::valid_name;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::time::{Duration, sleep, timeout};

#[cfg(test)]
mod tests;

const LIMIT: usize = 256;
const REQUEST: Duration = Duration::from_secs(3);
// Serialize this one mutation across Studio windows without queuing a stale
// second intent. Niri has no atomic compare-and-rename for external clients.
static RENAMING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Issue {
    Unavailable,
    Invalid,
    Duplicate,
    Changed,
    Busy,
    Unverified,
}

#[derive(Clone)]
pub struct Session {
    socket: Arc<Socket>,
    list: Arc<[NiriWorkspace]>,
    inverse: Option<(u64, Option<String>)>,
}

pub struct Change {
    session: Session,
    id: u64,
    desired: Option<String>,
    undo: bool,
}

pub struct ResultView {
    pub session: Session,
    /// An empty, unnamed workspace can be collected automatically. Never
    /// represent disappearance as a reversible rename of some other ID.
    pub disappeared: bool,
    pub acknowledged: bool,
}

async fn read(socket: &Arc<Socket>) -> Result<Vec<NiriWorkspace>, Issue> {
    socket.check().await.map_err(|_| Issue::Changed)?;
    let list = timeout(REQUEST, socket.client().workspaces())
        .await
        .map_err(|_| Issue::Unavailable)?
        .map_err(|_| Issue::Unavailable)?;
    socket.check().await.map_err(|_| Issue::Changed)?;
    let mut ids = HashSet::new();
    if list.is_empty() || list.len() > LIMIT || list.iter().any(|w| !ids.insert(w.id)) {
        return Err(Issue::Unavailable);
    }
    Ok(list)
}

fn selectable(item: &NiriWorkspace) -> bool {
    item.name.as_deref().is_none_or(valid_name)
        && item.output.as_deref().is_none_or(|s| {
            s.len() <= 256
                && !s.trim().is_empty()
                && !s.chars().any(|c| {
                    c.is_control()
                        || matches!(c, '\u{2028}' | '\u{2029}')
                        || super::is_bidi_or_format_char(c)
                })
        })
}

fn find(items: &[NiriWorkspace], id: u64) -> Result<&NiriWorkspace, Issue> {
    items.iter().find(|w| w.id == id).ok_or(Issue::Changed)
}

fn check(items: &[NiriWorkspace], id: u64, desired: Option<&str>) -> Result<(), Issue> {
    let target = find(items, id)?;
    if !selectable(target)
        || desired.is_some_and(|s| !valid_name(s))
        || target.name.as_deref() == desired
    {
        return Err(Issue::Invalid);
    }
    // Niri matches names case-insensitively, including on the target
    // itself. A case-only rename would be silently ignored.
    if desired.is_some_and(|name| {
        items.iter().any(|w| {
            w.name
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
        })
    }) {
        return Err(Issue::Duplicate);
    }
    Ok(())
}

impl Session {
    pub async fn load(client: &NiriClient) -> Result<Self, Issue> {
        let socket = managed_leaf::pin(client).await.ok_or(Issue::Unavailable)?;
        Self::open(socket).await
    }

    async fn open(socket: Arc<Socket>) -> Result<Self, Issue> {
        Ok(Self {
            list: read(&socket).await?.into(),
            socket,
            inverse: None,
        })
    }

    /// A manual refresh retains the previous inverse only while the same
    /// workspace on the same pinned compositor still has its saved name.
    pub async fn refresh(&self) -> Result<Self, Issue> {
        let mut fresh = Self::open(self.socket.clone()).await?;
        if let Some((id, name)) = &self.inverse
            && let Ok(old) = find(&self.list, *id)
            && let Ok(new) = find(&fresh.list, *id)
            && old.name == new.name
            && old.output == new.output
        {
            fresh.inverse = Some((*id, name.clone()));
        }
        Ok(fresh)
    }

    pub fn list(&self) -> &[NiriWorkspace] {
        &self.list
    }

    pub fn change(&self, id: u64, name: Option<String>) -> Result<Change, Issue> {
        check(&self.list, id, name.as_deref())?;
        Ok(Change {
            session: self.clone(),
            id,
            desired: name,
            undo: false,
        })
    }

    pub fn undo(&self) -> Option<Change> {
        let (id, name) = self.inverse.as_ref()?;
        let mut change = self.change(*id, name.clone()).ok()?;
        change.undo = true;
        Some(change)
    }
}

impl Change {
    pub fn target(&self) -> Option<&NiriWorkspace> {
        find(&self.session.list, self.id).ok()
    }
    pub fn desired(&self) -> Option<&str> {
        self.desired.as_deref()
    }
    pub fn undoing(&self) -> bool {
        self.undo
    }

    /// Recheck the displayed output, index and old name but never target an
    /// index which can be recycled when an empty workspace disappears.
    pub async fn apply(self) -> Result<ResultView, Issue> {
        let _lease = RENAMING.try_lock().map_err(|_| Issue::Busy)?;
        let socket = &self.session.socket;
        let original = find(&self.session.list, self.id)?;
        let before = read(socket).await?;
        let current = find(&before, self.id)?;
        if current.idx != original.idx
            || current.output != original.output
            || current.name != original.name
        {
            return Err(Issue::Changed);
        }
        check(&before, self.id, self.desired())?;
        let reference = Some(WorkspaceReference::Id(self.id));
        let client = socket.client();
        let command = async {
            match self.desired() {
                Some(name) => client.set_workspace_name(name, reference).await,
                None => client.unset_workspace_name(reference).await,
            }
        };
        let acknowledged = matches!(timeout(REQUEST, command).await, Ok(Ok(())));
        // An interrupted reply may follow a completed action. Observe only;
        // no fallback command, automatic retry or guessed restoration.
        let observed = async {
            for attempt in 0..5 {
                if attempt != 0 {
                    sleep(Duration::from_millis(50)).await;
                }
                let after = read(socket).await.map_err(|_| Issue::Unverified)?;
                let disappeared = match find(&after, self.id) {
                    Ok(item) if item.output == original.output && item.name == self.desired => {
                        false
                    }
                    Err(_) if self.desired.is_none() && original.active_window_id.is_none() => true,
                    _ => continue,
                };
                let inverse =
                    (!disappeared && !self.undo).then(|| (self.id, original.name.clone()));
                return Ok(ResultView {
                    session: Session {
                        socket: socket.clone(),
                        list: after.into(),
                        inverse,
                    },
                    acknowledged,
                    disappeared,
                });
            }
            Err(Issue::Unverified)
        };
        timeout(REQUEST, observed)
            .await
            .map_err(|_| Issue::Unverified)?
    }
}
