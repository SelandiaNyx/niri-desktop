//! Join an acknowledged presentation to its reviewed wallpaper.json.
//! The controller tracks what is on screen separately from what can be
//! replayed after restart. A startup, preview or hotplug never authors a
//! selection. File evidence comes from the document transaction layer.

use std::io;

use super::super::state::{WallpaperPlaylistConfig, WallpaperStateFile};
use super::{WallpaperBackendController, WallpaperDocument, WallpaperError};

/// Event notifications belong to the accepted program, never to a pending
/// Studio edit. The raw selection includes legacy aliases and fallback
/// paths, so compare document to document before any runtime normalization.
/// Unknown extensions and favorites have no influence on playback. The
/// two known property maps can also supply embedded Workshop roots.
fn same_program(accepted: &WallpaperStateFile, disk: &WallpaperStateFile) -> bool {
    accepted.selection == disk.selection
        && accepted.playlist == disk.playlist
        && accepted.roots == disk.roots
        && accepted.assets == disk.assets
        && accepted.rating_filter == disk.rating_filter
        && accepted.display == disk.display
        && accepted.engine == disk.engine
        && accepted.outputs == disk.outputs
        && ["wallpaper_properties", "scene_properties"]
            .iter()
            .all(|key| accepted.extra.get(*key) == disk.extra.get(*key))
}

impl WallpaperBackendController {
    /// Read on the worker. An invalid document is never a writable default.
    pub async fn read_preferences(&self) -> Result<WallpaperDocument, WallpaperError> {
        let path = self.state_path.clone();
        tokio::task::spawn_blocking(move || WallpaperDocument::open(&path))
            .await
            .map_err(io::Error::other)?
    }

    pub fn reviewed(&self) -> Option<&WallpaperDocument> {
        self.reviewed.as_ref()
    }

    /// Revert the entire provisional preference adoption after a refused
    /// handoff, including the absence of an initial document. A snapshot
    /// cannot be installed on a controller bound to an unrelated file.
    pub fn restore_preferences(
        &mut self,
        previous: Option<WallpaperDocument>,
        state: super::super::WallpaperStateFile,
    ) {
        if previous.as_ref().is_none_or(|doc| doc.covers(&self.state_path)) {
            self.reviewed = previous;
            self.state = state;
        }
    }

    /// Passive file detection and reconnects may tighten constraints. They
    /// may never authorize a resume or an increase in volume. Store manual
    /// limits as well as the derived flags, which the next event recomputes.
    pub fn retain_restrictions(&mut self, document: &WallpaperDocument) {
        if !document.covers(&self.state_path) {
            return;
        }
        let proposed = document.values();
        self.state.manual_paused |= proposed.manual_paused;
        self.state.paused |= self.state.manual_paused;
        self.state.audio.muted |= proposed.audio.muted;
        self.state.audio.volume = self.state.audio.volume.min(proposed.audio.volume);
        self.effective_muted |= self.state.audio.muted;
    }

    /// Replace only user-controlled preferences. Lock, occlusion and derived
    /// pause belong to the current session. Never resurrect a previous boot's
    /// lock or drop a live restriction by decoding the file.
    pub fn adopt_preferences(&mut self, document: WallpaperDocument) -> Result<(), WallpaperError> {
        if !document.covers(&self.state_path) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
        }
        let mut values = document.values().clone();
        values.auto_pause_reasons = std::mem::take(&mut self.state.auto_pause_reasons);
        values.paused =
            self.screen_locked || values.manual_paused || !values.auto_pause_reasons.is_empty();
        self.state = values;
        self.reviewed = Some(document);
        Ok(())
    }

    /// Check immediately before consuming a timer or EOF step. A metadata
    /// edit may move the revision without changing playback. In that case
    /// use the new document as the strict write base for the next selection,
    /// leaving runtime limits in place. Never adopt another program here.
    ///
    /// Pass the current clock for a timer tick and None for a confirmed
    /// EOF. Only a due timer opens the bounded document and its history.
    pub async fn confirm_rotation(&mut self, timer_tick_ms: Option<u64>) -> bool {
        if !self.state.playlist.enabled
            || self.suppress_rotation()
            || self.is_effectively_paused()
            || self.reviewed.is_none()
        {
            return false;
        }
        let ready = match timer_tick_ms {
            Some(now) => {
                let video = self.is_playing_video_renderer();
                self.scheduler.timer_due(&self.state, video, now)
            }
            None => self.state.playlist.is_finite_playback(),
        };
        if !ready {
            return false;
        }
        let Ok(fresh) = self.read_preferences().await else {
            return false;
        };
        self.retain_restrictions(&fresh);
        if self.is_effectively_paused()
            || self.reviewed.as_ref().is_none_or(|accepted| {
                !accepted.same_scope(&fresh) || !same_program(accepted.values(), fresh.values())
            })
        {
            return false;
        }
        self.reviewed = Some(fresh);
        true
    }

    /// Publish exactly the confirmed selection. Preserve every other leaf,
    /// including manual edits and transient pauses. If an editor moved the
    /// reviewed version while decoding, retain the actual on-screen state and
    /// tell the caller the change could not be confirmed on disk.
    pub async fn persist_selection(&mut self) -> Result<[u8; 32], WallpaperError> {
        let source = self
            .reviewed
            .clone()
            .ok_or(io::ErrorKind::InvalidInput)
            .map_err(io::Error::from)?;
        let selected = self.state.selection.clone();
        let document = tokio::task::spawn_blocking(move || {
            if !source.is_current()? {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
            }
            if source.values().selection == selected {
                return Ok(source);
            }
            let mut proposed = source.values().clone();
            proposed.selection = selected;
            let saved = source.commit_reviewed(&proposed)?;
            if saved.values().selection != proposed.selection {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
            }
            Ok::<_, WallpaperError>(saved)
        })
        .await
        .map_err(io::Error::other)??;
        let revision = document.revision();
        self.reviewed = Some(document);
        Ok(revision)
    }

    /// Synchronous compatibility entry point for a worker configuring one
    /// playlist. Detached controllers can create an initial file, but never
    /// adopt an existing file behind the caller's back.
    pub(super) fn persist_playlist(
        &mut self,
        playlist: WallpaperPlaylistConfig,
    ) -> Result<(), WallpaperError> {
        let document = if let Some(source) = &self.reviewed {
            let mut proposed = source.values().clone();
            proposed.playlist = playlist;
            let saved = source.commit_reviewed(&proposed)?;
            if saved.values().playlist != proposed.playlist {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
            }
            saved
        } else {
            let mut proposed = self.state.clone();
            proposed.playlist = playlist;
            proposed.paused = false;
            proposed.auto_pause_reasons.clear();
            proposed.save_to(&self.state_path)?;
            let saved = WallpaperDocument::open(&self.state_path)?;
            if saved.values() != &proposed {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
            }
            saved
        };
        self.state.playlist = document.values().playlist.clone();
        self.reviewed = Some(document);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
