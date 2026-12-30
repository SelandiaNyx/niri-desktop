//! Reviewed recording actions for the capture card. Only failure to connect
//! before any request was sent can establish an offline desktop. A timeout,
//! an incompatible daemon or a lost receipt can only trigger a status read.

use std::io::ErrorKind;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, IpcError, WireCodec};
use niridesk_sys::capture::RecordingDocument;
use niridesk_sys::{
    ScreenRecorderConfig, ScreenRecorderController, ScreenRecorderStatus, ScreenRecordingResult,
};
use tokio::sync::{Mutex, oneshot};

#[cfg(test)]
mod tests;

const PROBE: Duration = Duration::from_millis(800);
const CHANGE: Duration = Duration::from_secs(28);
const CHOOSER: Duration = Duration::from_secs(102);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Review {
    #[default]
    Unknown,
    Offline,
    Shell {
        active: bool,
        revision: [u8; 16],
    },
    Local {
        pid: u32,
        path: PathBuf,
    },
}

impl Review {
    pub(super) fn active(&self) -> bool {
        matches!(self, Self::Local { .. } | Self::Shell { active: true, .. })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Issue {
    Changed,
    Settings,
    Busy,
    Cancelled,
    Start,
    Save,
    Timeout,
    Unconfirmed,
}

pub(super) enum Event {
    Checked,
    Started(u32),
    Saved(ScreenRecordingResult),
    Failed(Issue),
}

pub(super) type Owner = Arc<Mutex<ScreenRecorderController>>;

fn local(status: ScreenRecorderStatus) -> Option<Review> {
    if !status.active {
        return None;
    }
    Some(match (status.pid, status.output_path) {
        (Some(pid), Some(path)) => Review::Local { pid, path },
        _ => Review::Unknown,
    })
}

async fn connection(socket: &Path) -> Result<Option<IpcClient>, Issue> {
    let connected = IpcClient::connect_with_codec_timeout(socket, WireCodec::Bincode, PROBE).await;
    match connected {
        Ok(client) => Ok(Some(client)),
        Err(IpcError::Io(error))
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            // Distinguish a genuinely missing or stale socket from a broken
            // link or a regular file. Never treat an access error as offline.
            match tokio::fs::symlink_metadata(socket).await {
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
                Ok(meta) if meta.file_type().is_socket() => Ok(None),
                _ => Err(Issue::Unconfirmed),
            }
        }
        Err(error) => Err(transport(error)),
    }
}

fn transport(error: IpcError) -> Issue {
    match error {
        IpcError::Io(error) if error.kind() == ErrorKind::TimedOut => Issue::Timeout,
        _ => Issue::Unconfirmed,
    }
}

async fn inspect(socket: &Path, controller: &mut ScreenRecorderController) -> Review {
    // A recording started locally still belongs to this process when the
    // desktop reappears. Never send its stop to a different controller.
    if let Some(review) = local(controller.status()) {
        return review;
    }
    let mut client = match connection(socket).await {
        Ok(Some(client)) => client,
        Ok(None) => return Review::Offline,
        Err(_) => return Review::Unknown,
    };
    match client
        .call_with_timeout(DaemonRequest::GetScreenRecording, PROBE)
        .await
    {
        Ok(DaemonResponse::ScreenRecording {
            active, revision, ..
        }) => Review::Shell { active, revision },
        _ => Review::Unknown,
    }
}

pub(super) async fn probe(socket: &Path, owner: &Owner) -> Review {
    let Ok(mut controller) = owner.try_lock() else {
        return Review::Unknown;
    };
    inspect(socket, &mut controller).await
}

fn received(
    response: DaemonResponse,
    wanted: bool,
    previous: [u8; 16],
    fps: u32,
) -> Result<(Review, Event), Issue> {
    match response {
        DaemonResponse::ScreenRecording {
            active,
            revision,
            output_path,
            duration_ms,
            file_size_bytes,
        } if active == wanted && revision != previous => {
            let review = Review::Shell { active, revision };
            if active && output_path.is_empty() && file_size_bytes == 0 {
                return Ok((review, Event::Started(fps)));
            }
            let path = PathBuf::from(output_path);
            if !active
                && file_size_bytes > 0
                && path.is_absolute()
                && !path
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            {
                return Ok((
                    review,
                    Event::Saved(ScreenRecordingResult {
                        output_path: path,
                        duration_ms,
                        file_size_bytes,
                    }),
                ));
            }
            Err(Issue::Unconfirmed)
        }
        DaemonResponse::Error { message, .. } => Err(match message.as_str() {
            "recording_changed" => Issue::Changed,
            "recording_settings" => Issue::Settings,
            "recording_busy" => Issue::Busy,
            "recording_cancelled" => Issue::Cancelled,
            "recording_start_failed" => Issue::Start,
            "recording_not_saved" => Issue::Save,
            _ => Issue::Unconfirmed,
        }),
        _ => Err(Issue::Unconfirmed),
    }
}

async fn remote(
    socket: &Path,
    revision: [u8; 16],
    settings: Option<[u8; 32]>,
    fps: u32,
    timeout: Duration,
) -> Result<(Review, Event), Issue> {
    let active = settings.is_some();
    let request = DaemonRequest::SetScreenRecording {
        active,
        revision,
        settings,
    };
    let response = IpcClient::send_oneshot_with_timeout(socket, request, timeout)
        .await
        .map_err(transport)?;
    received(response, active, revision, fps)
}

type Cancel = Option<oneshot::Receiver<()>>;

async fn cancelled(cancel: Cancel) {
    if let Some(cancel) = cancel
        && cancel.await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

// Keep the edited document with the request, so that a cancelled chooser or
// failed encoder still leaves a valid Undo for an already completed save.
pub(super) struct Selection {
    pub config: ScreenRecorderConfig,
    pub document: Option<RecordingDocument>,
}

impl Selection {
    async fn save(&mut self) -> Result<[u8; 32], Issue> {
        let reviewed = self.document.take().ok_or(Issue::Settings)?;
        let draft = self.config.clone();
        let (saved, revision) = tokio::task::spawn_blocking(move || {
            let current = reviewed.save(&draft)?;
            let revision = current.start_revision()?;
            std::io::Result::Ok((current, revision))
        })
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(Issue::Settings)?;
        self.document = Some(saved);
        Ok(revision)
    }
}

async fn next(
    socket: &Path,
    controller: &mut ScreenRecorderController,
    review: &Review,
    selected: &mut Selection,
    mut cancel: Cancel,
) -> Result<(Review, Event), Issue> {
    if cancel.as_mut().is_some_and(|rx| rx.try_recv().is_ok()) {
        return Err(Issue::Cancelled);
    }
    let fps = selected.config.fps.as_u32();
    let limit = if !review.active()
        && matches!(
            selected.config.target,
            niridesk_sys::RecordTarget::Portal | niridesk_sys::RecordTarget::FocusedWindow
        ) {
        CHOOSER
    } else {
        CHANGE
    };
    let settings = if review.active() {
        // A stop must work even after the preferences file is moved, edited
        // or unreadable. In particular it never persists cached UI options.
        None
    } else {
        Some(selected.save().await?)
    };

    if cancel.as_mut().is_some_and(|rx| rx.try_recv().is_ok()) {
        return Err(Issue::Cancelled);
    }
    match review {
        Review::Shell { revision, .. } => {
            let request = remote(socket, *revision, settings, fps, limit);
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => result,
                _ = cancelled(cancel) => {
                    // Only the original idle token can cancel this selection.
                    // Wait for the first RPC to confirm the outcome. If the
                    // chooser already committed, its new revision is safe.
                    let stop = DaemonRequest::SetScreenRecording {
                        active: false, revision: *revision, settings: None,
                    };
                    let _ = IpcClient::send_oneshot_with_timeout(socket, stop, PROBE).await;
                    request.await
                }
            }
        }
        Review::Local { .. } => {
            let saved = controller.stop().await.ok().flatten().ok_or(Issue::Save)?;
            Ok((inspect(socket, controller).await, Event::Saved(saved)))
        }
        Review::Offline => {
            // The desktop might have appeared while preferences were being
            // saved. Probe only; never redirect this action to the new owner.
            if connection(socket).await?.is_some() {
                return Err(Issue::Changed);
            }
            let checked =
                tokio::task::spawn_blocking(move || ScreenRecorderConfig::for_start(settings))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or(Issue::Settings)?;
            let started = tokio::select! {
                biased;
                _ = cancelled(cancel) => return Err(Issue::Cancelled),
                status = controller.start_confirmed(&checked) => status.map_err(|_| Issue::Start)?,
            };
            let local = local(started).ok_or(Issue::Unconfirmed)?;
            Ok((local, Event::Started(fps)))
        }
        Review::Unknown => Err(Issue::Unconfirmed),
    }
}

/// Closing Studio cancels any launch still awaiting a source. A local stop
/// already in progress must retain the controller until its receipt arrives.
/// A remote stop belongs to the daemon even if the client exits.
pub(super) async fn control(
    socket: PathBuf,
    owner: Owner,
    displayed: Review,
    mut selected: Selection,
    cancel: Cancel,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> (Review, Event, Option<RecordingDocument>) {
    let (review, event) = run(socket, owner, displayed, &mut selected, cancel, shutdown).await;
    // A settings rejection by the daemon can indicate a change between
    // publication and launch. Require a deliberate refresh before retrying.
    if matches!(event, Event::Failed(Issue::Settings)) {
        selected.document = None;
    }
    (review, event, selected.document)
}

async fn run(
    socket: PathBuf,
    owner: Owner,
    displayed: Review,
    config: &mut Selection,
    cancel: Cancel,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> (Review, Event) {
    if matches!(displayed, Review::Local { .. }) {
        return act(socket, owner, displayed, config, cancel).await;
    }
    let pending = match displayed {
        Review::Shell {
            active: false,
            revision,
        } => Some(revision),
        _ => None,
    };
    tokio::select! {
        biased;
        _ = async { let _ = shutdown.wait_for(|closing| *closing).await; } => {
            if let Some(revision) = pending {
                let request = DaemonRequest::SetScreenRecording {
                    active: false, revision, settings: None,
                };
                let _ = IpcClient::send_oneshot_with_timeout(&socket, request, PROBE).await;
            }
            (Review::Unknown, Event::Failed(Issue::Cancelled))
        }
        result = act(socket.clone(), owner, displayed, config, cancel) => result,
    }
}

async fn act(
    socket: PathBuf,
    owner: Owner,
    displayed: Review,
    config: &mut Selection,
    cancel: Cancel,
) -> (Review, Event) {
    let Ok(mut controller) = owner.try_lock() else {
        return (Review::Unknown, Event::Failed(Issue::Busy));
    };
    let current = inspect(&socket, &mut controller).await;
    if displayed == Review::Unknown {
        return if current == Review::Unknown {
            (current, Event::Failed(Issue::Unconfirmed))
        } else {
            (current, Event::Checked)
        };
    }
    if displayed != current {
        return (
            reconciled(current, &displayed),
            Event::Failed(Issue::Changed),
        );
    }
    match next(&socket, &mut controller, &displayed, config, cancel).await {
        Ok(verified) => verified,
        Err(issue) => {
            let now = inspect(&socket, &mut controller).await;
            (reconciled(now, &displayed), Event::Failed(issue))
        }
    }
}

fn reconciled(current: Review, displayed: &Review) -> Review {
    if current == Review::Offline && matches!(displayed, Review::Shell { .. }) {
        Review::Unknown
    } else {
        current
    }
}
