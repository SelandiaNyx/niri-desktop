//! Async entry to the guarded Pulse connection, shared mixer lock and volatile
//! per-window profile receipts. No subprocess, daemon activation or saved state.
//! PATH lookup below is used only for separately installed optional effects.

use super::review::{ProfileChange, ProfileEffect, ProfileIssue, ProfileReview};
use super::transaction::{History, ProfileBackend};
use super::types::{AudioCardInfo, AudioCardsProbe};
use crate::audio::pulse_client::PulseSession;
use std::env;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

pub(in crate::audio_profiles) fn command_exists_in_path(
    bin: &str,
    path_var: Option<&OsStr>,
) -> Option<PathBuf> {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return None;
    }
    let pv = path_var?;
    for dir in env::split_paths(pv) {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(bin);
        if candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        {
            return Some(candidate);
        }
    }
    None
}

/// The UI observes this serial only on a native mixer event. Card profile
/// changes can leave every sink and source name unchanged.
#[derive(Clone)]
pub struct CardProfiles {
    history: Arc<Mutex<History>>,
    mixer: Arc<Mutex<()>>,
    pub(crate) revision: Arc<AtomicU64>,
}

impl CardProfiles {
    pub(crate) fn new(mixer: Arc<Mutex<()>>) -> Self {
        Self {
            history: Arc::default(),
            mixer,
            revision: Arc::default(),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub async fn read(&self) -> Result<ProfileReview, ProfileIssue> {
        self.read_with(connect).await
    }

    pub(super) async fn read_with<B: ProfileBackend>(
        &self,
        open: impl FnOnce() -> Result<B, ProfileIssue> + Send + 'static,
    ) -> Result<ProfileReview, ProfileIssue> {
        let mut guard = self.history.clone().lock_owned().await;
        let events = self.revision.clone();
        let revision = self.revision();
        tokio::task::spawn_blocking(move || {
            guard.invalidate();
            let mut live = open()?.inspect()?;
            if events.load(Ordering::Acquire) != revision {
                return Err(ProfileIssue::Changed);
            }
            live.revision = revision;
            Ok(guard.review(live))
        })
        .await
        .map_err(|_| ProfileIssue::Incomplete)?
    }

    pub async fn apply(&self, proposal: ProfileChange) -> Result<ProfileEffect, ProfileIssue> {
        self.apply_with(proposal, connect).await
    }

    pub(super) async fn apply_with<B: ProfileBackend>(
        &self,
        proposal: ProfileChange,
        open: impl FnOnce() -> Result<B, ProfileIssue> + Send + 'static,
    ) -> Result<ProfileEffect, ProfileIssue> {
        let mut guard = self
            .history
            .clone()
            .try_lock_owned()
            .map_err(|_| ProfileIssue::Busy)?;
        if !guard.authorizes(&proposal) || self.revision() != proposal.view.revision {
            return Err(ProfileIssue::Changed);
        }
        let mixer = self
            .mixer
            .clone()
            .try_lock_owned()
            .map_err(|_| ProfileIssue::Busy)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        let revision = self.revision.clone();
        let requested = RequestGuard(Arc::new(AtomicBool::new(true)));
        let live = requested.0.clone();

        // Native connect and operation deadlines cancel their own operations.
        // A separate Tokio timeout cannot stop an already running blocking
        // worker and could cause a write *after* we told the user it failed.
        let result = tokio::task::spawn_blocking(move || {
            let _mixer = mixer;
            if !live.load(Ordering::Acquire) || Instant::now() >= deadline {
                guard.invalidate();
                return Err(ProfileIssue::Changed);
            }
            let session = open().inspect_err(|_| guard.invalidate())?;
            guard.apply(&session, &proposal, || {
                live.load(Ordering::Acquire)
                    && Instant::now() < deadline
                    && revision.load(Ordering::Acquire) == proposal.view.revision
            })
        })
        .await;
        drop(requested);
        result.map_err(|_| ProfileIssue::Unverified)?
    }
}

struct RequestGuard(Arc<AtomicBool>);

impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn connect() -> Result<PulseSession, ProfileIssue> {
    PulseSession::connect("NiriDesk-Cards").map_err(|_| ProfileIssue::Offline)
}

/// Compatibility read-only view. Serialized reports cannot authorize writes.
pub async fn probe_audio_cards_status() -> AudioCardsProbe {
    match tokio::task::spawn_blocking(|| connect()?.inspect()).await {
        Ok(Ok(live)) => live.probe,
        _ => AudioCardsProbe {
            pactl_available: true,
            error: Some("audio card inventory unavailable".into()),
            ..Default::default()
        },
    }
}

pub async fn probe_audio_cards() -> Vec<AudioCardInfo> {
    probe_audio_cards_status().await.cards
}
