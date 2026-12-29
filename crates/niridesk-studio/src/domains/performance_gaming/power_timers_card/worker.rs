//! A serialized timer save and optional reload request. Every disk access
//! runs in the blocking pool. Reject old/error replies. Never retry a write
//! or substitute a live power command if the daemon is missing.

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION};
use niridesk_sys::{PowerTimer, PowerTimersDocument as Document};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Read,
    Set(PowerTimer, u32),
    Undo,
    Reload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Working,
    Ready,
    Reload { saved: bool, queued: bool },
    Failed(ErrorKind),
}

pub(super) struct Report {
    pub current: Option<Document>,
    pub status: Status,
}

async fn notify(socket: &Path) -> bool {
    tokio::time::timeout(Duration::from_millis(900), async {
        let Ok(mut client) = IpcClient::connect(socket).await else {
            return false;
        };
        if !matches!(
            client.call(DaemonRequest::Ping).await,
            Ok(DaemonResponse::Pong {
                protocol_version: PROTOCOL_VERSION,
                ..
            })
        ) {
            return false;
        }
        matches!(client.call(DaemonRequest::ReloadPowerTimers).await,
            Ok(DaemonResponse::Ack { message }) if message == "power_timers_queued")
    })
    .await
    .unwrap_or(false)
}

async fn failed(root: PathBuf, kind: ErrorKind, reread: bool) -> Report {
    let current = if reread {
        tokio::task::spawn_blocking(move || Document::open_in(&root))
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        None
    };
    Report {
        current,
        status: Status::Failed(kind),
    }
}

pub(super) async fn perform(
    resolve: impl FnOnce() -> PathBuf + Send + 'static,
    socket: PathBuf,
    source: Option<Document>,
    action: Action,
) -> Report {
    let result = tokio::task::spawn_blocking(move || {
        let root = resolve();
        let update = (|| -> std::io::Result<Document> {
            if action == Action::Read {
                return Document::open_in(&root);
            }
            let doc = source.ok_or(ErrorKind::InvalidInput)?;
            // An explicitly reconfigured XDG root invalidates the prior view
            // even if the old directory is still readable and unchanged.
            doc.check_root(&root)?;
            match action {
                Action::Set(timer, minutes) => doc.set(timer, minutes),
                Action::Undo => doc.undo(),
                Action::Reload => doc.check_current().map(|()| doc),
                Action::Read => Err(ErrorKind::InvalidInput.into()),
            }
        })();
        (root, update)
    })
    .await;
    let Ok((root, update)) = result else {
        return Report {
            current: None,
            status: Status::Failed(ErrorKind::Other),
        };
    };
    let doc = match update {
        Ok(doc) => doc,
        Err(e) => return failed(root, e.kind(), action != Action::Read).await,
    };
    if action == Action::Read {
        return Report {
            current: Some(doc),
            status: Status::Ready,
        };
    }
    let queued = notify(&socket).await;
    let recheck = tokio::task::spawn_blocking(move || doc.check_current().map(|()| doc)).await;
    match recheck {
        Ok(Ok(doc)) => Report {
            current: Some(doc),
            status: Status::Reload {
                saved: action != Action::Reload,
                queued,
            },
        },
        Ok(Err(e)) => failed(root, e.kind(), true).await,
        Err(_) => failed(root, ErrorKind::Other, true).await,
    }
}
