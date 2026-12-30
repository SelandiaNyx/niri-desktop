//! Bind the intended layout to live Wayland identities before taking over
//! an orphaned daemon. Recheck all media, dimensions and identities after
//! presentation. A legacy daemon never receives a batch mutation or raw Load.

use niridesk_ipc::wallpaper::{
    LoadRequest, ManagedAssignment, ManagedChange, ManagedPhase, ManagedRequest, ManagedState,
    OutputStatus, WallpaperdClient,
};

use super::super::batch::Source;
use super::super::refresh::{OutputChange, Surface};
use super::WallpaperError;
use super::present::targets;

pub(in crate::wallpaper_engine::wallpaperd_client) enum Selection<'a> {
    Video {
        load: &'a LoadRequest,
        surfaces: &'a mut Vec<Surface>,
    },
    Batch {
        sources: Vec<Source>,
        assignments: &'a mut Vec<ManagedAssignment>,
    },
}

impl Selection<'_> {
    pub(super) async fn discover(
        &mut self,
        client: &WallpaperdClient,
        spawned_here: bool,
    ) -> Result<Option<ManagedState>, WallpaperError> {
        let (sources, assignments) = match self {
            Self::Video { load, surfaces } => {
                // Preserve single-source support for the headless harness.
                // Real Wayland globals are required for automatic recovery.
                // Reject ambiguous names before requesting ownership.
                let status = client
                    .status()
                    .await
                    .map_err(|_| WallpaperError::RendererUnconfirmed)?;
                if targets(&status.outputs, load, false).is_none() {
                    return Err(WallpaperError::RendererBusy);
                }
                **surfaces = Surface::snapshot(&status.outputs);
                return Ok(None);
            }
            Self::Batch {
                sources,
                assignments,
            } => (sources, assignments),
        };
        let (state, outputs) = client
            .managed_outputs()
            .await
            .map_err(|_| WallpaperError::RendererBusy)?;
        if state.pending() {
            return Err(WallpaperError::RendererBusy);
        }
        if outputs.len() != sources.len() || outputs.iter().zip(sources.iter())
            .any(|(target,source)| source.load.output.as_ref() != Some(&target.name))
        {
            // This is before Claim and Prepare. Only the very first
            // transaction of our own child can be deferred automatically.
            // Attached, previously used and unknown daemons remain busy.
            return Err(if spawned_here && state == ManagedState::initial(state.daemon_pid) {
                WallpaperError::OutputTopologyPending
            } else {
                WallpaperError::RendererBusy
            });
        }
        for (target, source) in outputs.into_iter().zip(sources.iter()) {
            assignments.push(ManagedAssignment {
                target,
                kind: source.kind,
                load: source.load.clone(),
            });
        }
        if !ManagedAssignment::valid_batch(assignments) {
            return Err(WallpaperError::RendererRejected);
        }
        Ok(Some(state))
    }

    // Both the snapshot used to build the request and the final live check
    // must agree with the issuing controller, even across a quick resize.
    pub(super) fn on(&self, change: &OutputChange) -> bool {
        let targets = change.targets();
        match self {
            Self::Video { load, surfaces } => {
                !change.is_independent()
                    && load.output.is_none()
                    && targets.len() == surfaces.len()
                    && surfaces
                        .iter()
                        .zip(targets)
                        .all(|(surface, target)| surface.matches(target))
            }
            Self::Batch { assignments, .. } => {
                change.is_independent() && assignments.iter().map(|e| &e.target).eq(targets)
            }
        }
    }

    pub(super) async fn prepare(
        &mut self,
        client: &WallpaperdClient,
        observed: Option<ManagedState>,
        expected: ManagedState,
    ) -> Result<ManagedRequest, WallpaperError> {
        match self {
            Self::Video { load, surfaces } => {
                let status = client
                    .status()
                    .await
                    .map_err(|_| WallpaperError::RendererUnconfirmed)?;
                if Surface::snapshot(&status.outputs) != **surfaces {
                    return Err(WallpaperError::RendererBusy);
                }
                Ok(ManagedRequest::Prepare {
                    expected,
                    targets: targets(&status.outputs, load, false)
                        .ok_or(WallpaperError::RendererBusy)?,
                    load: Box::new((*load).clone()),
                })
            }
            Self::Batch { assignments, .. } => {
                if !observed.is_some_and(|state| {
                    state == expected || state.advance(ManagedChange::Claim) == Some(expected)
                }) {
                    return Err(WallpaperError::RendererBusy);
                }
                Ok(ManagedRequest::PrepareBatch {
                    expected,
                    entries: assignments.to_vec(),
                })
            }
        }
    }

    pub(super) async fn confirms(
        &self,
        client: &WallpaperdClient,
        state: ManagedState,
        status: &[OutputStatus],
        change: Option<&OutputChange>,
    ) -> bool {
        if let Some(change) = change
            && !change.matches(client, state).await
        {
            return false;
        }
        match self {
            Self::Video { load, surfaces } => {
                targets(status, load, true).is_some() && Surface::snapshot(status) == **surfaces
            }
            Self::Batch { assignments, .. } => {
                batch_matches(
                    client,
                    state,
                    status,
                    assignments,
                    state.phase == ManagedPhase::Displayed,
                )
                .await
            }
        }
    }
}

pub(super) async fn batch_matches(
    client: &WallpaperdClient,
    state: ManagedState,
    status: &[OutputStatus],
    assignments: &[ManagedAssignment],
    staged: bool,
) -> bool {
    if status.len() != assignments.len() {
        return false;
    }
    let Ok((current, layout)) = client.managed_outputs().await else {
        return false;
    };
    current == state
        && layout.iter().eq(assignments.iter().map(|a| &a.target))
        && assignments.iter().all(|entry| {
            let target = &entry.target;
            status.iter().any(|out| {
                out.name == target.name
                    && [out.logical_width, out.logical_height] == target.logical
                    && [out.physical_width, out.physical_height] == target.physical
                    && out.scale_120 == target.scale_120
                    && out.active_path.as_ref() == Some(&entry.load.path)
                    && out.media_kind == Some(entry.kind)
                    && out.media_width.unwrap_or(0) > 0
                    && out.media_height.unwrap_or(0) > 0
                    && entry.load.fit_mode == Some(out.requested_fit_mode)
                    && !out.finite_playback
                    && (!staged || (out.paused && out.muted))
            })
        })
}
