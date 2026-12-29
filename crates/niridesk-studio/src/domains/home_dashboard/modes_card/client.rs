//! Worker-only scene client. Negotiate on the same credential-checked
//! socket as the request. Only a verified absent default socket allows
//! local edits. A timeout, incompatible peer, replaced endpoint, or dropped
//! receipt never issues a retry or silently switches execution paths.

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION, SceneAction, SceneGoal,
    SceneReview, SceneStage,
};
use niridesk_sys::{
    desktop_modes::ScenePlan,
    fs_safe::{effective_uid, transaction::Directory},
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Issue {
    Read,
    Offline,
    Peer,
    Changed,
    Unconfirmed,
}

pub(super) struct Preview {
    pub view: SceneReview,
    ticket: Option<Ticket>,
}

struct Ticket {
    issued: Instant,
    local: Option<(Box<ScenePlan>, (u64, u64))>,
}

impl Preview {
    pub fn ready(&self) -> bool {
        self.ticket.is_some() && self.view.stage == SceneStage::Ready
    }
    pub(super) fn new(view: SceneReview, local: Option<(Box<ScenePlan>, (u64, u64))>) -> Self {
        Self {
            view,
            ticket: (view.stage == SceneStage::Ready).then(|| Ticket {
                issued: Instant::now(),
                local,
            }),
        }
    }

    pub async fn confirm(self, socket: PathBuf) -> Result<Self, Issue> {
        let ticket = self.ticket.ok_or(Issue::Changed)?;
        if ticket.issued.elapsed() >= Duration::from_secs(90) {
            return Err(Issue::Changed);
        }
        if let Some((plan, expected)) = ticket.local {
            return tokio::task::spawn_blocking(move || {
                if absent(&socket) != Some(expected) {
                    return Err(Issue::Changed);
                }
                let receipt = plan
                    .apply_offline(|| absent(&socket) == Some(expected))
                    .map_err(|_| Issue::Unconfirmed)?;
                verify(self.view, receipt)
            })
            .await
            .map_err(|_| Issue::Unconfirmed)?;
        }
        let reply = call(
            &socket,
            SceneAction::Confirm {
                revision: self.view.revision,
            },
        )
        .await?;
        verify(self.view, reply)
    }
}

fn verify(before: SceneReview, view: SceneReview) -> Result<Preview, Issue> {
    if view.stage == SceneStage::Changed {
        return Err(Issue::Changed);
    }
    if !matches!(view.stage, SceneStage::Completed | SceneStage::Incomplete)
        || before.revision != view.revision
        || before.goal != view.goal
        || before.changes != view.changes
        || before.before != view.before
        || before.target != view.target
        || before.skipped != view.skipped
        || before.offline != view.offline
        || view.confirmed.iter().any(|p| !view.changes.contains(p))
        || view.stage == SceneStage::Completed
            && (view.confirmed != view.changes
                || match view.goal {
                    Some(SceneGoal::Apply(profile)) => view.active != Some(profile),
                    Some(SceneGoal::Undo | SceneGoal::Keep) => view.active.is_some(),
                    None => true,
                })
    {
        return Err(Issue::Unconfirmed);
    }
    Ok(Preview::new(view, None))
}

fn absent(path: &Path) -> Option<(u64, u64)> {
    if path != niridesk_ipc::protocol::default_socket_path() {
        return None;
    }
    let dir = Directory::open(path.parent()?, effective_uid()).ok()?;
    dir.require_private().ok()?;
    if !matches!(fs::symlink_metadata(path),Err(e) if e.kind()==ErrorKind::NotFound) {
        return None;
    }
    dir.verify().ok()?;
    dir.identity().ok()
}

pub(super) async fn inspect(socket: PathBuf, goal: Option<SceneGoal>) -> Result<Preview, Issue> {
    let path = socket.clone();
    if let Some(local) = tokio::task::spawn_blocking(move || {
        let id = absent(&path)?;
        let root = niridesk_sys::state_root_dir();
        Some(
            ScenePlan::inspect_in(&root, None, goal)
                .map(|plan| Preview::new(plan.review(), Some((Box::new(plan), id))))
                .map_err(|_| Issue::Read),
        )
    })
    .await
    .map_err(|_| Issue::Read)?
    {
        return local;
    }
    let view = call(&socket, SceneAction::Inspect(goal)).await?;
    if view.offline
        || goal.is_some() && view.goal != goal
        || view.stage == SceneStage::Ready && (view.revision == [0; 32] || view.goal.is_none())
        || matches!(view.stage, SceneStage::Completed | SceneStage::Changed)
    {
        return Err(Issue::Peer);
    }
    Ok(Preview::new(view, None))
}

async fn call(path: &Path, action: SceneAction) -> Result<SceneReview, Issue> {
    let mut client = IpcClient::connect(path).await.map_err(|_| Issue::Offline)?;
    match client.call(DaemonRequest::Ping).await {
        Ok(DaemonResponse::Pong {
            protocol_version: PROTOCOL_VERSION,
            ..
        }) => {}
        _ => return Err(Issue::Peer),
    }
    let reply = client
        .call_with_timeout(DaemonRequest::Scene(action), Duration::from_secs(18))
        .await;
    match reply {
        Ok(DaemonResponse::SceneReview(view)) => Ok(view),
        _ if matches!(action, SceneAction::Confirm { .. }) => Err(Issue::Unconfirmed),
        Ok(DaemonResponse::Error { .. }) => Err(Issue::Read),
        _ => Err(Issue::Peer),
    }
}
