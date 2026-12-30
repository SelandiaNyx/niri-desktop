//! One bounded video switch. Only the pinned daemon may mark its own
//! reservation displayed. Check all output names, media and dimensions
//! before commit. A lost reply never falls back to a legacy load or a
//! speculative preview.

use std::time::Duration;

use niridesk_ipc::wallpaper::{
    IpcError, LoadRequest, ManagedChange, ManagedPhase, ManagedRequest, ManagedState, MediaKind,
    OutputStatus, WallpaperLayer,
};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::super::sanitize::WALLPAPERD_LOAD_TIMEOUT;
use super::{WallpaperError, WallpaperdSession};

const CHECK_INTERVAL: Duration = Duration::from_millis(35);
const RECOVERY_BUDGET: Duration = Duration::from_millis(320);

pub(super) fn targets(
    outputs: &[OutputStatus],
    load: &LoadRequest,
    displayed: bool,
) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for output in outputs {
        if load
            .output
            .as_ref()
            .is_some_and(|name| name != &output.name)
        {
            if output.active_path.is_some() {
                return None;
            }
            continue;
        }
        if output.name.trim().is_empty() || output.logical_width == 0 || output.logical_height == 0
        {
            return None;
        }
        if displayed
            && (output.active_path.as_ref() != Some(&load.path)
                || output.media_kind != Some(MediaKind::Video)
                || output.media_width.unwrap_or(0) == 0
                || output.media_height.unwrap_or(0) == 0)
        {
            return None;
        }
        names.push(output.name.clone());
    }
    names.sort_unstable();
    (!names.is_empty() && names.windows(2).all(|pair| pair[0] != pair[1])).then_some(names)
}

#[derive(Clone, Copy)]
struct Attempt {
    before: ManagedState,
    loading: ManagedState,
    commit_sent: bool,
}

impl Attempt {
    fn matches(self, state: ManagedState) -> bool {
        state.revision == self.loading.revision
            && state.installed == self.loading.installed
            && state.daemon_pid == self.loading.daemon_pid
    }

    fn committed(self, state: ManagedState) -> bool {
        self.commit_sent
            && self
                .loading
                .advance(ManagedChange::Display)
                .and_then(|s| s.advance(ManagedChange::Commit))
                == Some(state)
    }
}

impl WallpaperdSession {
    pub(in crate::wallpaper_engine::wallpaperd_client) async fn present_video(
        &mut self,
        layer: WallpaperLayer,
        hwdec: &str,
        fade: u64,
        load: LoadRequest,
    ) -> Result<u32, WallpaperError> {
        self.forget_exited();
        let mut attempt = None;
        let deadline = Instant::now() + WALLPAPERD_LOAD_TIMEOUT;
        let started = timeout_at(deadline, async {
            let pid = self.ensure_running(layer, hwdec, fade).await?;
            let before = self.acquire().await?;
            let loading = before
                .advance(ManagedChange::Begin)
                .ok_or(WallpaperError::RendererBusy)?;
            let client = self.probe();
            let status = client
                .status()
                .await
                .map_err(|_| WallpaperError::RendererUnconfirmed)?;
            let outputs =
                targets(&status.outputs, &load, false).ok_or(WallpaperError::RendererBusy)?;
            attempt = Some(Attempt {
                before,
                loading,
                commit_sent: false,
            });
            self.managed = Some(loading);
            let prepare = ManagedRequest::Prepare {
                expected: before,
                targets: outputs.clone(),
                load: Box::new(load.clone()),
            };
            match self
                .client()
                .with_timeout(WALLPAPERD_LOAD_TIMEOUT)
                .manage(prepare)
                .await
            {
                Ok(_) => {}
                Err(IpcError::DaemonError(_)) => {
                    // The bridge also maps a dropped oneshot to a daemon
                    // error. Reinspect before treating this as a refusal.
                    return Err(WallpaperError::RendererBusy);
                }
                Err(_) => return Err(WallpaperError::RendererUnconfirmed),
            }
            let displayed = loop {
                let state = client
                    .manage(ManagedRequest::Inspect)
                    .await
                    .map_err(|_| WallpaperError::RendererUnconfirmed)?;
                if !attempt.is_some_and(|a| a.matches(state)) {
                    return Err(WallpaperError::RendererBusy);
                }
                self.managed = Some(state);
                match state.phase {
                    ManagedPhase::Loading => sleep(CHECK_INTERVAL).await,
                    ManagedPhase::Displayed => break state,
                    ManagedPhase::Failed => return Err(WallpaperError::RendererRejected),
                    _ => return Err(WallpaperError::RendererUnconfirmed),
                }
            };
            let status = client
                .status()
                .await
                .map_err(|_| WallpaperError::RendererUnconfirmed)?;
            if targets(&status.outputs, &load, true).as_ref() != Some(&outputs) {
                return Err(WallpaperError::RendererUnconfirmed);
            }
            // The candidate is still muted and paused. Replace event slots
            // now so even a late EOF for the same filename cannot advance
            // the new playlist entry. No event can precede this subscription.
            if !self.ensure_subscriber().await {
                return Err(WallpaperError::RendererUnconfirmed);
            }
            // Reserve time for the final conditional response. Do not
            // start a commit at the edge of the caller's deadline.
            if deadline.saturating_duration_since(Instant::now()) < Duration::from_millis(150) {
                return Err(WallpaperError::RendererUnconfirmed);
            }
            if let Some(attempt) = attempt.as_mut() {
                attempt.commit_sent = true;
            }
            let live = client
                .manage(ManagedRequest::Commit {
                    expected: displayed,
                })
                .await
                .map_err(|_| WallpaperError::RendererUnconfirmed)?;
            self.managed = Some(live);
            Ok(pid)
        })
        .await
        .unwrap_or(Err(WallpaperError::RendererUnconfirmed));
        if started.is_ok() {
            return started;
        }
        let mut outcome = started;
        if let Some(attempt) = attempt
            && let Ok(Some(resolved)) = timeout(RECOVERY_BUDGET, self.resolve(attempt)).await
        {
            outcome = resolved;
        }
        if outcome.is_err()
            && self.active.is_none()
            && self.managed.is_none_or(|state| state.installed.is_none())
        {
            // A never-used managed process also expires by itself. Losing
            // the socket is not permission to terminate any other instance.
            if self.managed.is_some_and(|state| !state.pending()) {
                let _ = timeout(Duration::from_millis(120), self.retire()).await;
            }
            self.forget();
        }
        outcome
    }

    /// An acknowledgement can be lost after either Prepare or Commit. Only
    /// accept an exact live revision after we actually sent that Commit.
    /// Abort only the candidate we reserved, including a raced Displayed.
    async fn resolve(&mut self, attempt: Attempt) -> Option<Result<u32, WallpaperError>> {
        let client = self.probe();
        let mut state = client.manage(ManagedRequest::Inspect).await.ok()?;
        if state == attempt.before {
            self.managed = Some(state);
            return None;
        }
        if attempt.committed(state) {
            self.managed = Some(state);
            return Some(Ok(state.daemon_pid));
        }
        if !attempt.matches(state) {
            return None;
        }
        if state.pending() {
            state = client
                .manage(ManagedRequest::Abort { expected: state })
                .await
                .ok()?;
        }
        self.managed = Some(state);
        match state.phase {
            ManagedPhase::Failed => Some(Err(WallpaperError::RendererRejected)),
            ManagedPhase::Unconfirmed => Some(Err(WallpaperError::RendererUnconfirmed)),
            _ => None,
        }
    }
}
