//! Prepare one complete set of connector assignments. Keep the session in
//! batch mode only after the caller accepts the displayed generation. No
//! single item represents this layout for EOF, fallback or live fit edits.

use niridesk_ipc::wallpaper::{
    IpcError, LoadRequest, ManagedAssignment, ManagedOutput, ManagedPhase, ManagedRequest,
    ManagedState, MediaKind, OutputStatus, WallpaperdClient,
};

use super::super::WallpaperError;
use super::super::scanner::{WallpaperItem, WallpaperKind};
use super::super::state::{WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs};
use super::lifecycle::Playback;
use super::managed::Selection;
use super::sanitize::{
    WALLPAPERD_CONTROL_TIMEOUT, WALLPAPERD_PROBE_TIMEOUT, sanitize_hwdec_pref,
    validate_runtime_socket_path,
};
use super::{WALLPAPERD_DEFAULT_CROSSFADE_MS, WallpaperdSession, to_wallpaperd_layer};

pub(crate) struct ActiveWallpaperdBatch {
    pub(super) pid: u32,
    // A failed replacement may advance the daemon revision without changing
    // the installed content. Never relabel our old entries after a lost
    // Commit acknowledgement for a different installed generation.
    installed: u64,
    pub(super) entries: Vec<ManagedAssignment>,
    pub(super) paused: bool,
}

pub(super) struct Source {
    pub(super) kind: MediaKind,
    pub(super) load: LoadRequest,
}

fn sources(
    entries: &[(&str, &WallpaperItem, &WallpaperDisplayPrefs)],
    playback: &Playback<'_>,
) -> Result<Vec<Source>, WallpaperError> {
    let mut sources = Vec::with_capacity(entries.len());
    for &(name, item, display) in entries {
        let kind = match item.kind {
            WallpaperKind::Image => MediaKind::Image,
            WallpaperKind::Video => MediaKind::Video,
            _ => return Err(WallpaperError::RendererRejected),
        };
        if !super::concrete(name)
            || !item.media_path.is_absolute()
            || item
                .media_path
                .to_str()
                .is_none_or(|path| path.chars().any(char::is_control))
        {
            return Err(WallpaperError::RendererRejected);
        }
        let load = playback.load(item, Some(name), display, None)?;
        sources.push(Source { kind, load });
    }
    sources.sort_unstable_by(|a, b| a.load.output.cmp(&b.load.output));
    if sources.is_empty()
        || sources
            .windows(2)
            .any(|p| p[0].load.output == p[1].load.output)
    {
        return Err(WallpaperError::RendererRejected);
    }
    let mut speaker = false;
    for source in &mut sources {
        if source.kind == MediaKind::Image || speaker {
            source.load.muted = Some(true);
        } else {
            speaker = true;
        }
    }
    Ok(sources)
}

impl WallpaperdSession {
    pub(crate) async fn send_batch(
        &mut self,
        entries: &[(&str, &WallpaperItem, &WallpaperDisplayPrefs)],
        engine: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        effective_muted: bool,
        target_paused: bool,
        change: Option<&super::OutputChange>,
    ) -> Result<ActiveWallpaperdBatch, WallpaperError> {
        let sources = sources(
            entries,
            &Playback {
                engine_prefs: engine,
                audio,
                effective_muted,
                target_paused,
                finite_playback: false,
            },
        )?;
        validate_runtime_socket_path(&self.socket)?;
        let mut assignments = Vec::new();
        let pid = self
            .present_selection(
                to_wallpaperd_layer(engine),
                &sanitize_hwdec_pref(engine),
                WALLPAPERD_DEFAULT_CROSSFADE_MS,
                &mut Selection::Batch {
                    sources,
                    assignments: &mut assignments,
                },
                change,
            )
            .await?;
        let paused = target_paused
            && assignments
                .iter()
                .any(|entry| entry.kind == MediaKind::Video);
        let installed = self
            .managed
            .filter(|state| state.daemon_pid == pid && state.phase == ManagedPhase::Live)
            .and_then(|state| state.installed)
            .ok_or(WallpaperError::RendererUnconfirmed)?;
        Ok(ActiveWallpaperdBatch {
            pid,
            installed,
            entries: assignments,
            paused,
        })
    }

    pub(crate) fn set_batch(&mut self, batch: ActiveWallpaperdBatch) {
        self.active = None;
        self.installation = std::sync::Arc::new(());
        self.batch = Some(batch);
    }

    pub(crate) fn is_batch(&self) -> bool {
        self.batch.is_some()
    }

    pub(crate) fn has_video(&self) -> bool {
        self.active.is_some()
            || self.batch.as_ref().is_some_and(|batch| {
                batch
                    .entries
                    .iter()
                    .any(|entry| entry.kind == MediaKind::Video)
            })
    }

    /// The Commit response is the receipt. Do not issue a new fallible
    /// round trip after the old media has already been released.
    pub(crate) fn active_batch_receipt(&self) -> Option<(ManagedState, &[ManagedAssignment])> {
        let batch = self.batch.as_ref()?;
        let known = self.managed?;
        (known.daemon_pid == batch.pid
            && known.installed == Some(batch.installed)
            && !known.pending()
            && self.instance.as_ref()?.peer().pid() == batch.pid)
            .then_some((known, &batch.entries))
    }

    /// Revalidate a committed layout without acquiring an owner or opening
    /// a media file. A different generation cannot inherit old controls.
    pub(crate) async fn current_batch_outputs(
        &self,
    ) -> Result<Vec<(ManagedOutput, OutputStatus)>, WallpaperError> {
        let (known, entries) = self
            .active_batch_receipt()
            .ok_or(WallpaperError::RendererUnconfirmed)?;
        let observed = self.observed_outputs(known).await?;
        if observed
            .iter()
            .all(|(target, out)| assigned(entries, target, out))
        {
            Ok(observed)
        } else {
            Err(WallpaperError::RendererUnconfirmed)
        }
    }

    pub(super) async fn observed_outputs(
        &self,
        known: ManagedState,
    ) -> Result<Vec<(ManagedOutput, OutputStatus)>, WallpaperError> {
        match self.observe(known).await? {
            View::Complete(outputs) => Ok(outputs),
            View::Incomplete(_) => Err(WallpaperError::RendererUnconfirmed),
        }
    }

    pub(super) async fn observe(&self, known: ManagedState) -> Result<View, WallpaperError> {
        if self.installed_state()? != known {
            return Err(WallpaperError::RendererBusy);
        }
        validate_runtime_socket_path(&self.socket)?;
        let client = self.client().with_timeout(WALLPAPERD_PROBE_TIMEOUT);
        tokio::time::timeout(WALLPAPERD_CONTROL_TIMEOUT, observe(&client, known))
            .await
            .map_err(|_| WallpaperError::RendererUnconfirmed)?
    }
}

pub(super) enum View {
    Complete(Vec<(ManagedOutput, OutputStatus)>),
    Incomplete(Vec<OutputStatus>),
}

async fn observe(client: &WallpaperdClient, known: ManagedState) -> Result<View, WallpaperError> {
    use WallpaperError::{RendererBusy, RendererUnconfirmed};
    // InspectOutputs rejects empty or unconfigured layouts. Keep a partial
    // view separate: even validated media cannot authorize a new assignment
    // or playback resume when a global is unknown.
    let before = match client.managed_outputs().await {
        Ok(layout) => layout,
        Err(IpcError::DaemonError(_)) => {
            let inspect = || client.manage(ManagedRequest::Inspect);
            if inspect().await.ok() != Some(known) {
                return Err(RendererBusy);
            }
            let status = client.status().await.map_err(|_| RendererUnconfirmed)?;
            return if status.pid == known.daemon_pid
                && !status.headless
                && inspect().await.ok() == Some(known)
            {
                if status.outputs.is_empty() {
                    Ok(View::Complete(Vec::new()))
                } else {
                    Ok(View::Incomplete(status.outputs))
                }
            } else {
                Err(RendererUnconfirmed)
            };
        }
        Err(_) => return Err(RendererUnconfirmed),
    };
    if before.0 != known {
        return Err(RendererBusy);
    }
    let status = client.status().await.map_err(|_| RendererUnconfirmed)?;
    let after = client
        .managed_outputs()
        .await
        .map_err(|_| RendererUnconfirmed)?;
    // Status has no wl_registry global. Matching layout reads on both sides
    // exclude a same-name replacement midway through this snapshot.
    if before != after || status.pid != known.daemon_pid || status.headless {
        return Err(RendererUnconfirmed);
    }
    align(before.1, status.outputs)
        .map(View::Complete)
        .ok_or(RendererUnconfirmed)
}

fn align(
    layout: Vec<ManagedOutput>,
    mut active: Vec<OutputStatus>,
) -> Option<Vec<(ManagedOutput, OutputStatus)>> {
    if layout.len() != active.len() {
        return None;
    }
    active.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut observed = Vec::with_capacity(layout.len());
    for (target, out) in layout.into_iter().zip(active) {
        if !super::concrete(&target.name)
            || out.name != target.name
            || [out.logical_width, out.logical_height] != target.logical
            || [out.physical_width, out.physical_height] != target.physical
            || out.scale_120 != target.scale_120
        {
            return None;
        }
        // No source is a useful, recoverable observation after hotplug.
        // It must not be promoted to a successful installation, even when
        // the connector happens to have the same name as before.
        if out.active_path.is_none()
            && (out.media_kind.is_some() || out.media_width.is_some() || out.media_height.is_some())
        {
            return None;
        }
        observed.push((target, out));
    }
    Some(observed)
}

pub(super) fn assigned(
    entries: &[ManagedAssignment],
    target: &ManagedOutput,
    out: &OutputStatus,
) -> bool {
    matches_media(entries, Some(target.global), out)
}

pub(super) fn matches_media(
    entries: &[ManagedAssignment],
    global: Option<u32>,
    out: &OutputStatus,
) -> bool {
    let Some(path) = &out.active_path else {
        return out.media_kind.is_none() && out.media_width.is_none() && out.media_height.is_none();
    };
    let Ok(index) = entries.binary_search_by(|entry| entry.target.name.cmp(&out.name)) else {
        return false;
    };
    let entry = &entries[index];
    global.is_none_or(|global| entry.target.global == global)
        && path == &entry.load.path
        && out.media_kind == Some(entry.kind)
        && out.media_width.unwrap_or(0) > 0
        && out.media_height.unwrap_or(0) > 0
        && entry.load.fit_mode == Some(out.requested_fit_mode)
        && !out.finite_playback
}
