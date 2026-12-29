//! Serialize one appearance transaction on a blocking worker. The only
//! daemon mutation is a request to project a checked revision into memory.
//! Disk failure, an old peer, and a changed readback are distinct outcomes.
//! No raw path or user data ever crosses this IPC boundary.

use super::{Action, Status, Work};
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION};
use niridesk_sys::AppearanceDocument;
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub(super) struct Outcome {
    pub document: Option<Arc<AppearanceDocument>>,
    pub status: Status,
}

async fn reload(socket: &Path, revision: [u8; 32]) -> bool {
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
        // Never fall back to ReloadTheme: versions without this request
        // can write settings again and reload unrelated domains.
        matches!(
            client.call(DaemonRequest::ReloadAppearance { revision }).await,
            Ok(DaemonResponse::Ack { message }) if message == "appearance_loaded"
        )
    })
    .await
    .unwrap_or(false)
}

fn apply(work: &Work, root: &Path) -> io::Result<AppearanceDocument> {
    match work.action {
        Action::Refresh | Action::External => AppearanceDocument::open_in(root),
        Action::Undo => work.document.as_ref().ok_or(ErrorKind::NotFound)?.undo(),
        Action::Save => {
            let doc = work.document.as_ref().ok_or(ErrorKind::InvalidData)?;
            doc.save_projection(&work.before, &work.after)
        }
    }
}

fn failed(kind: ErrorKind, document: Option<AppearanceDocument>) -> Outcome {
    Outcome {
        document: document.map(Arc::new),
        status: Status::Failed(kind),
    }
}

pub(super) async fn run(
    work: Work,
    socket: PathBuf,
    root: impl FnOnce() -> PathBuf + Send + 'static,
) -> Outcome {
    let action = work.action;
    // Imports and resets authorize only their own reviewed files.
    let before = matches!(action, Action::Save | Action::Undo)
        .then(|| work.document.clone())
        .flatten();
    let outcome = tokio::task::spawn_blocking(move || {
        let root = root();
        match apply(&work, &root) {
            Ok(doc) => Ok((root, doc)),
            Err(error) => {
                // A checked re-read is safe after a conflict. It must not
                // authorize replay of the edit that just failed.
                let latest = if action == Action::Refresh {
                    None
                } else {
                    AppearanceDocument::open_in(&root).ok()
                };
                Err(failed(error.kind(), latest))
            }
        }
    })
    .await;
    let (root, doc) = match outcome {
        Ok(Ok(pair)) => pair,
        Ok(Err(report)) => return report,
        Err(_) => return failed(ErrorKind::Other, None),
    };
    // A reviewed external import authorizes a change to appearance.json
    // alone. Publishing follower files or changing other programs here would
    // commit unreviewed changes beyond the selected profile.
    if matches!(action, Action::Refresh | Action::External) {
        return Outcome {
            document: Some(Arc::new(doc)),
            status: Status::Ready,
        };
    }
    let session = reload(&socket, doc.revision()).await;
    // A peer can answer after a second editor has already replaced the file.
    // Never attach the previous receipt or a success label to that version.
    tokio::task::spawn_blocking(move || {
        if let Err(error) = doc.check_current() {
            failed(error.kind(), AppearanceDocument::open_in(&root).ok())
        } else {
            let updated = before
                .as_ref()
                .is_none_or(|previous| super::publication::sync_followers(previous, &doc));
            if let Err(error) = doc.check_current() {
                return failed(error.kind(), AppearanceDocument::open_in(&root).ok());
            }
            Outcome {
                document: Some(Arc::new(doc)),
                status: if updated {
                    Status::Applied {
                        session,
                        undo: action == Action::Undo,
                    }
                } else {
                    Status::Paused { session }
                },
            }
        }
    })
    .await
    .unwrap_or_else(|_| failed(ErrorKind::Other, None))
}

#[cfg(test)]
mod tests;
