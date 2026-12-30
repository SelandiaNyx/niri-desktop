//! One bounded wallpaper switch. Only the pinned daemon may mark its own
//! reservation displayed. Check all output names, media and dimensions
//! before commit. A lost reply never falls back to a legacy load or a
//! speculative preview.

use std::time::Duration;

use niridesk_ipc::wallpaper::{
    IpcError, LoadRequest, ManagedChange, ManagedPhase, ManagedRequest, ManagedState, MediaKind,
    OutputStatus, WallpaperLayer,
};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::super::refresh::{Binding, OutputChange, concrete};
use super::super::sanitize::WALLPAPERD_LOAD_TIMEOUT;
use super::{Selection, WallpaperError, WallpaperdSession};

const CHECK_INTERVAL: Duration = Duration::from_millis(35);
const RECOVERY_BUDGET: Duration = Duration::from_millis(320);

pub(super) fn targets(
    outputs: &[OutputStatus],
    load: &LoadRequest,
    displayed: bool,
) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut unique = std::collections::BTreeSet::new();
    for output in outputs {
        if !concrete(&output.name) || !unique.insert(&output.name) {
            return None;
        }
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
        if output.logical_width == 0
            || output.logical_height == 0
            || output.physical_width == 0
            || output.physical_height == 0
            || output.scale_120 == 0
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
    (!names.is_empty()).then_some(names)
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
        change: Option<&OutputChange>,
    ) -> Result<(ManagedState, Binding), WallpaperError> {
        let mut surfaces = Vec::new();
        let pid = self
            .present_selection(
                layer,
                hwdec,
                fade,
                &mut Selection::Video {
                    load: &load,
                    surfaces: &mut surfaces,
                },
                change,
            )
            .await?;
        let known = self
            .managed
            .filter(|state| state.daemon_pid == pid && state.phase == ManagedPhase::Live)
            .ok_or(WallpaperError::RendererUnconfirmed)?;
        let installed = known.installed.ok_or(WallpaperError::RendererUnconfirmed)?;
        Ok((known, Binding::new(installed, surfaces, change)))
    }

    pub(in crate::wallpaper_engine::wallpaperd_client) async fn present_selection(
        &mut self,
        layer: WallpaperLayer,
        hwdec: &str,
        fade: u64,
        selection: &mut Selection<'_>,
        change: Option<&OutputChange>,
    ) -> Result<u32, WallpaperError> {
        if change.is_none() {
            self.forget_exited();
        }
        let mut attempt = None;
        let deadline = Instant::now() + WALLPAPERD_LOAD_TIMEOUT;
        let started = timeout_at(deadline, async {
            // Recovery is strictly narrower than a user-initiated switch.
            // No relaunch, ownership transfer or unbound socket fallback.
            let bound = if let Some(change) = change {
                Some(change.bound_state(self)?)
            } else {
                self.ensure_running(layer, hwdec, fade).await?;
                None
            };
            let client = self.probe();
            let observed = selection.discover(&client, self.spawned_by_self() && self.managed.is_none() && change.is_none()).await?;
            let before = match bound {
                Some(state) => state,
                None => self.acquire().await?,
            };
            let pid = before.daemon_pid;
            let loading = before
                .advance(ManagedChange::Begin)
                .ok_or(WallpaperError::RendererBusy)?;
            let prepare = selection.prepare(&client, observed, before).await?;
            if let Some(change) = change
                && (!selection.on(change) || !change.matches(&client, before).await)
            {
                return Err(WallpaperError::RendererBusy);
            }
            attempt = Some(Attempt {
                before,
                loading,
                commit_sent: false,
            });
            self.managed = Some(loading);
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
            if !selection
                .confirms(&client, displayed, &status.outputs, change)
                .await
            {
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
        // Keep the pinned, unclaimed child during a short registry race.
        // It owns no wallpaper yet and has its own idle expiry.
        if started.is_ok() || matches!(started, Err(WallpaperError::OutputTopologyPending)) {
            return started;
        }
        let mut outcome = started;
        if let Some(attempt) = attempt
            && let Ok(Some(resolved)) =
                timeout(RECOVERY_BUDGET, self.resolve(attempt, selection, change)).await
        {
            outcome = resolved;
        }
        if outcome.is_err()
            && change.is_none()
            && !self.is_active()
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
    async fn resolve(
        &mut self,
        attempt: Attempt,
        selection: &Selection<'_>,
        change: Option<&OutputChange>,
    ) -> Option<Result<u32, WallpaperError>> {
        let client = self.probe();
        let mut state = client.manage(ManagedRequest::Inspect).await.ok()?;
        if state == attempt.before {
            self.managed = Some(state);
            return None;
        }
        if attempt.committed(state) {
            self.managed = Some(state);
            // A lost commit reply can straddle a hotplug or a reconnection.
            // Re-read the actual media and current topology before success.
            let status = client.status().await.ok()?;
            if !selection
                .confirms(&client, state, &status.outputs, change)
                .await
            {
                return Some(Err(WallpaperError::RendererUnconfirmed));
            }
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
