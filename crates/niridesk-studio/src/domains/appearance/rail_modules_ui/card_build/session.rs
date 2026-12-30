//! Keep file I/O and the Shell acknowledgement off the GTK thread. A retry
//! rechecks the same reviewed bytes and never publishes a second transaction.
//! A closed socket cannot undo an otherwise successful durable write.

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};
use niridesk_sys::{RailLayoutConfig, RailLayoutDocument as Document};
use std::{io, path::PathBuf, time::Duration};

pub(super) enum Action {
    Read,
    Set(RailLayoutConfig),
    Undo,
    Retry,
}

pub(super) enum Status {
    Loaded,
    Accepted,
    Unconfirmed,
}

pub(super) enum Error {
    Changed,
    Read,
    Write,
}

pub(super) async fn run(
    socket: PathBuf,
    old: Option<Document>,
    action: Action,
) -> Result<(Document, Status), Error> {
    let reading = matches!(action, Action::Read);
    let next = tokio::task::spawn_blocking(move || -> io::Result<Document> {
        if matches!(action, Action::Read) {
            return Document::open_in(&niridesk_sys::state_root_dir());
        }
        let doc = old.ok_or(io::ErrorKind::AlreadyExists)?;
        match action {
            Action::Set(cfg) => doc.set(&cfg),
            Action::Undo => doc.undo(),
            Action::Read | Action::Retry => {
                doc.check_current()?;
                Ok(doc)
            }
        }
    })
    .await
    .map_err(|_| Error::Read)?
    .map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => Error::Changed,
        _ if reading => Error::Read,
        _ => Error::Write,
    })?;
    if reading {
        return Ok((next, Status::Loaded));
    }
    let expected = next.revision();
    let call = DaemonRequest::ReloadRailLayoutReviewed { revision: expected };
    let reply = IpcClient::send_oneshot_with_timeout(&socket, call, Duration::from_secs(3)).await;
    let status = match reply {
        Ok(DaemonResponse::RailLayoutLoaded { revision }) if revision == expected => {
            Status::Accepted
        }
        Ok(DaemonResponse::Error { message, .. }) if message == "rail_layout_changed" => {
            return Err(Error::Changed);
        }
        _ => Status::Unconfirmed,
    };
    Ok((next, status))
}
