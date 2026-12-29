//! Night-light storage and optional session refresh. Loading and all file
//! comparisons run off GTK. A rejected write sends no IPC. Protocol-1 peers
//! without the reload extension never receive a second, mutating request.

use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION};
use niridesk_sys::{
    NightLightDocument as Document, apps_and_store::MigratedNightLightState as State,
};

use super::NightStatus;

pub(super) enum Change {
    Read,
    Set {
        enabled: Option<bool>,
        kelvin: Option<u16>,
    },
    Undo,
}

pub(super) struct Report {
    pub document: Option<Document>,
    pub status: NightStatus,
}

async fn notify(socket: &Path, next: State) -> bool {
    tokio::time::timeout(Duration::from_millis(1200), async {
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
        let expected = format!("night_light={} kelvin={}", next.enabled, next.kelvin);
        matches!(
            client.call(DaemonRequest::ReloadNightLight).await,
            Ok(DaemonResponse::Ack { message }) if message == expected
        )
    })
    .await
    .unwrap_or(false)
}

fn apply(change: Change, source: Option<Document>, root: &Path) -> io::Result<Document> {
    match change {
        Change::Read => Document::open_in(root),
        Change::Set { enabled, kelvin } => source.ok_or(ErrorKind::NotFound)?.set(enabled, kelvin),
        Change::Undo => source.ok_or(ErrorKind::NotFound)?.undo(),
    }
}

async fn recover(root: PathBuf, kind: ErrorKind, attempted: bool) -> Report {
    let document = if attempted {
        tokio::task::spawn_blocking(move || Document::open_in(&root))
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        None
    };
    Report {
        document,
        status: NightStatus::Failed { kind, attempted },
    }
}

pub(super) async fn run(
    resolve: impl FnOnce() -> PathBuf + Send + 'static,
    socket: PathBuf,
    change: Change,
    source: Option<Document>,
) -> Report {
    let read = matches!(change, Change::Read);
    let undo = matches!(change, Change::Undo);
    let result = tokio::task::spawn_blocking(move || {
        let root = resolve();
        let result = apply(change, source, &root);
        (root, result)
    })
    .await;
    let Ok((root, result)) = result else {
        return Report {
            document: None,
            status: NightStatus::Failed {
                kind: ErrorKind::Other,
                attempted: !read,
            },
        };
    };
    let document = match result {
        Ok(document) => document,
        Err(e) => return recover(root, e.kind(), !read).await,
    };
    if read {
        return Report {
            document: Some(document),
            status: NightStatus::Ready,
        };
    }
    let session = notify(&socket, document.values()).await;
    // An external editor or another Studio window may have changed the file
    // while we waited for the shell. Never turn a stale reply into a new undo.
    let current =
        tokio::task::spawn_blocking(move || document.check_current().map(|()| document)).await;
    match current {
        Ok(Ok(document)) => Report {
            document: Some(document),
            status: NightStatus::Saved { session, undo },
        },
        Ok(Err(e)) => recover(root, e.kind(), true).await,
        Err(_) => recover(root, ErrorKind::Other, true).await,
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
