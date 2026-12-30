//! All-or-nothing playback for independent displays. Only a committed,
//! validated document may supply inputs. This module neither writes preferences
//! nor chooses a global replacement on failure. The previous renderer survives
//! until the complete replacement has presented and committed.

mod plan;
mod refresh;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::Weak;

use niridesk_ipc::wallpaper::{ManagedAssignment, ManagedOutput, MediaKind};

use super::super::{WallpaperDocument, WallpaperError, WallpaperItem, WallpaperKind};
use super::WallpaperBackendController;

#[derive(Default)]
pub(super) struct Session {
    // A stalled file server can outlive a timed-out blocking lookup. It
    // cannot start playback or admit a queue of redundant lookups.
    lookup: Weak<()>,
    offline: BTreeSet<String>,
    sources: plan::Sources,
}

/// Receipt for one installed media source on a concrete Wayland output.
/// The global only has meaning in the pinned process that reported it.
#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeOutput {
    pub name: String,
    pub global: u32,
    pub path: PathBuf,
    pub kind: WallpaperKind,
    pub logical: [u32; 2],
    pub physical: [u32; 2],
    pub scale_120: u32,
}

/// A point-in-time result. Re-read it on output changes. A newly attached
/// screen is blank until a fresh transaction binds it. No output name or
/// numeric process ID from this view authorizes a later control request.
#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeLayout {
    pub pid: u32,
    pub generation: u64,
    pub has_video: bool,
    pub outputs: Vec<RuntimeOutput>,
    pub blank: Vec<String>,
    pub disconnected: Vec<String>,
    pub needs_reapply: bool,
}

// These receipts often appear inside Results. Debug output must not leak
// the user's media paths or user-chosen monitor names on an error path.
impl fmt::Debug for RuntimeOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeOutput")
            .field("global", &self.global)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for RuntimeLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeLayout")
            .field("generation", &self.generation)
            .field("outputs", &self.outputs.len())
            .field("blank", &self.blank.len())
            .field("disconnected", &self.disconnected.len())
            .field("needs_reapply", &self.needs_reapply)
            .finish_non_exhaustive()
    }
}

impl RuntimeOutput {
    fn from_assignment(entry: &ManagedAssignment, current: &ManagedOutput) -> Self {
        Self {
            name: current.name.clone(),
            global: current.global,
            path: PathBuf::from(&entry.load.path),
            kind: match entry.kind {
                MediaKind::Image => WallpaperKind::Image,
                MediaKind::Video => WallpaperKind::Video,
            },
            logical: current.logical,
            physical: current.physical,
            scale_120: current.scale_120,
        }
    }
}

impl RuntimeLayout {
    /// A pure mirror still uses the normal global image or video route.
    /// Retain a fit-only or offline assignment even when all paths match.
    pub fn requested(document: &WallpaperDocument) -> bool {
        Self::configured(document.values())
    }

    fn configured(state: &super::super::WallpaperStateFile) -> bool {
        state.outputs.values().any(|v| !v.is_empty())
    }

    // A temporary global override retains independent preferences.
    // Never run a finite source whose EOF the scheduler must suppress.
    pub(super) fn finite_source(
        state: &super::super::WallpaperStateFile,
        target: Option<&str>,
    ) -> bool {
        // The legacy explicit single-output API retains its own playback
        // contract. It never participates in automatic layout recovery.
        let named = niridesk_ipc::wallpaper::normalize_output_target(target).is_some();
        (named || !Self::configured(state)) && state.playlist.is_finite_playback()
    }

    fn committed(controller: &WallpaperBackendController) -> Result<Self, WallpaperError> {
        let (known, entries) = controller
            .wallpaperd
            .active_batch_receipt()
            .ok_or(WallpaperError::RendererUnconfirmed)?;
        let generation = known.installed.ok_or(WallpaperError::RendererUnconfirmed)?;
        Ok(Self {
            pid: known.daemon_pid,
            generation,
            has_video: entries.iter().any(|e| e.kind == MediaKind::Video),
            outputs: entries
                .iter()
                .map(|e| RuntimeOutput::from_assignment(e, &e.target))
                .collect(),
            blank: Vec::new(),
            disconnected: controller.layouts.offline.iter().cloned().collect(),
            needs_reapply: false,
        })
    }
}

impl WallpaperBackendController {
    /// True for a committed independent layout, including an all-image one.
    /// This is a local routing hint. Use current_output_layout for live data.
    pub fn has_output_layout(&self) -> bool {
        self.wallpaperd.is_batch()
    }

    /// Do not advance the global playlist before a first independent
    /// activation or while its renderer is offline and awaiting recovery.
    pub fn suppress_rotation(&self) -> bool {
        self.has_output_layout() || RuntimeLayout::configured(&self.state)
    }

    /// Use the document returned by the caller's successful commit or open.
    /// File reads stay off the event loop. The caller owns adoption of saved
    /// preferences, withdrawal of GTK backgrounds and retry or undo on error.
    pub async fn apply_output_layout(
        &mut self,
        document: &WallpaperDocument,
        connected: &[String],
        library: &[WallpaperItem],
    ) -> Result<RuntimeLayout, WallpaperError> {
        let plan = self.layouts.resolve(document, connected, library).await?;
        let state = document.values();
        let paused =
            self.screen_locked || state.manual_paused || !self.state.auto_pause_reasons.is_empty();
        let muted = state.audio.muted || self.smart_auto_muted;
        self.stage.check_release().await?;
        let entries = plan.entries();
        let batch = self
            .wallpaperd
            .send_batch(&entries, &state.engine, &state.audio, muted, paused, None)
            .await?;
        // The pinned daemon has now committed. Cache its receipt before any
        // other await. A failing readback later cannot turn a success into
        // a request to submit the same transaction twice.
        self.wallpaperd.set_batch(batch);
        self.layouts.sources.remember(&plan, Some(state));
        self.layouts.offline = plan.offline;
        let receipt = RuntimeLayout::committed(self)?;
        self.state.paused = paused;
        self.effective_muted = muted;
        self.stage.retire_default_for_replacement().await;
        self.stage.clear_wallpaper_or_shutdown(false).await;
        Ok(receipt)
    }

    /// Read the installed generation from the same pinned owner. Distinguish
    /// a missing output from a newly configured but as yet blank surface.
    /// No attempt is made to respawn, adopt or provision either case.
    pub async fn current_output_layout(&self) -> Result<Option<RuntimeLayout>, WallpaperError> {
        if !self.has_output_layout() {
            return Ok(None);
        }
        let observed = self.wallpaperd.current_batch_outputs().await?;
        let (known, entries) = self
            .wallpaperd
            .active_batch_receipt()
            .ok_or(WallpaperError::RendererUnconfirmed)?;
        let mut offline = self.layouts.offline.clone();
        offline.extend(entries.iter().map(|e| e.target.name.clone()));
        let mut outputs = Vec::with_capacity(observed.len());
        let mut blank = Vec::new();
        let mut changed = observed.len() != entries.len();
        for (target, out) in observed {
            offline.remove(&target.name);
            if out.active_path.is_none() {
                blank.push(target.name);
                changed = true;
                continue;
            }
            // The client checked media, fit, generation and physical ID.
            // A retained output may have resized since it was installed.
            let index = entries
                .binary_search_by(|e| e.target.name.cmp(&target.name))
                .map_err(|_| WallpaperError::RendererUnconfirmed)?;
            let entry = &entries[index];
            changed |= entry.target != target;
            outputs.push(RuntimeOutput::from_assignment(entry, &target));
        }
        Ok(Some(RuntimeLayout {
            pid: known.daemon_pid,
            generation: known.installed.ok_or(WallpaperError::RendererUnconfirmed)?,
            has_video: outputs.iter().any(|o| o.kind == WallpaperKind::Video),
            outputs,
            blank,
            disconnected: offline.into_iter().collect(),
            needs_reapply: changed,
        }))
    }
}
