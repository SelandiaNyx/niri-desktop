//! Schedule transaction and single, revision-bound desktop reload. An old
//! peer or timeout leaves the saved plan intact. Never replay the request via
//! another theme setter or confuse an acknowledgement with a disk write.

use super::{Action, Status, Work};
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, PROTOCOL_VERSION};
use niridesk_sys::{DayNightDocument, DayNightMode};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub(super) struct Outcome {
    pub source: Option<Arc<DayNightDocument>>,
    pub zone: Option<glib::TimeZone>,
    pub status: Status,
}

impl Outcome {
    fn failed(kind: ErrorKind) -> Self {
        Self {
            source: None,
            zone: None,
            status: Status::Failed(kind),
        }
    }
}

fn prepare(root: &Path, work: Work) -> io::Result<Arc<DayNightDocument>> {
    if work.action == Action::Read {
        return DayNightDocument::open_in(root).map(Arc::new);
    }
    let source = work.source.ok_or(ErrorKind::NotFound)?;
    if DayNightDocument::open_in(root)?.revision() != source.revision() {
        return Err(ErrorKind::AlreadyExists.into());
    }
    match work.action {
        Action::Save => source.save(work.target).map(Arc::new),
        Action::Undo => source.undo().map(Arc::new),
        Action::Apply
            if source.values().mode != DayNightMode::Off && source.values() == work.target =>
        {
            // The immediate action affects both domains. Reject it if a
            // different editor already installed a new appearance.
            work.appearance
                .ok_or(ErrorKind::NotFound)?
                .check_current()?;
            source.check_current()?;
            Ok(source)
        }
        _ => Err(ErrorKind::InvalidInput.into()),
    }
}

async fn notify(socket: &Path, revision: [u8; 32], resume: bool) -> bool {
    tokio::time::timeout(Duration::from_secs(2), async {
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
        let expected = if resume {
            "schedule_applied"
        } else {
            "schedule_loaded"
        };
        matches!(
            client.call(DaemonRequest::ReloadDayNightSchedule{revision,resume}).await,
            Ok(DaemonResponse::Ack {message}) if message == expected
        )
    })
    .await
    .unwrap_or(false)
}

pub(super) async fn run(
    work: Work,
    socket: PathBuf,
    root: impl FnOnce() -> PathBuf + Send + 'static,
) -> Outcome {
    let action = work.action;
    let result = tokio::task::spawn_blocking(move || {
        let source = prepare(&root(), work)?;
        Ok::<_, io::Error>((source, glib::TimeZone::local()))
    })
    .await;
    let (doc, zone) = match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => return Outcome::failed(error.kind()),
        Err(_) => return Outcome::failed(ErrorKind::Other),
    };
    let status = if action == Action::Read {
        Status::Ready
    } else {
        let resume = action == Action::Apply;
        let session = notify(&socket, doc.revision(), resume).await;
        // An ACK can arrive after a second editor won. Do not attach the
        // first editor's outcome or undo to an unrelated revision.
        let checked = Arc::clone(&doc);
        match tokio::task::spawn_blocking(move || checked.check_current()).await {
            Ok(Ok(())) => (),
            Ok(Err(e)) => return Outcome::failed(e.kind()),
            Err(_) => return Outcome::failed(ErrorKind::Other),
        }
        if resume {
            Status::Applied(session)
        } else {
            Status::Saved {
                session,
                undo: action == Action::Undo,
                off: doc.values().mode == DayNightMode::Off,
            }
        }
    };
    Outcome {
        source: Some(doc),
        zone: Some(zone),
        status,
    }
}
