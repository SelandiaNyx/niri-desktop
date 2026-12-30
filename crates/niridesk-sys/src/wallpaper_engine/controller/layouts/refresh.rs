//! Recover the installed mode when Wayland outputs change. Only a matching
//! controller can redeem the change. No Stage handoff, selection, playlist
//! progression or persistence is performed by an automatic recovery.

use super::{
    RuntimeLayout, RuntimeOutput, WallpaperBackendController, WallpaperDocument, WallpaperError,
    WallpaperItem, WallpaperKind,
};
use crate::wallpaper_engine::{OutputChange, OutputRefresh};

impl WallpaperBackendController {
    /// Read-only. Pass the *complete* set of active output names. Coalesce
    /// identical changes and wait for a new event on a transient mismatch.
    pub async fn output_refresh(
        &self,
        connected: &[String],
    ) -> Result<OutputRefresh, WallpaperError> {
        self.wallpaperd.output_refresh(connected).await
    }

    /// Retry the exact confirmed policy on a matching topology. A rejected
    /// candidate may change the attempt number but not the installation or
    /// the retry identity. The caller should not retry it on every repaint.
    pub async fn reapply_outputs(
        &mut self,
        change: &OutputChange,
        document: &WallpaperDocument,
        library: &[WallpaperItem],
    ) -> Result<RuntimeLayout, WallpaperError> {
        change.bound_state(&self.wallpaperd)?;
        let names = change
            .targets()
            .iter()
            .map(|target| target.name.clone())
            .collect::<Vec<_>>();
        if !matches!(self.output_refresh(&names).await?, OutputRefresh::Reapply(ref current) if current == change)
        {
            return Err(WallpaperError::RendererBusy);
        }
        let mut constrained = document.values().clone();
        constrained.audio.volume = constrained.audio.volume.min(self.state.audio.volume);
        let state = &constrained;
        // Reconnecting is not an explicit request to resume or unmute.
        // A manual restriction may still be live while a save is pending.
        let paused = self.screen_locked
            || state.manual_paused
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty();
        let muted = state.audio.muted || self.state.audio.muted || self.smart_auto_muted;
        let receipt = if change.is_independent() {
            self.layouts.sources.check(state)?;
            let plan = self.layouts.resolve(document, &names, library).await?;
            if !self.layouts.sources.compatible(&plan) {
                return Err(WallpaperError::RendererBusy);
            }
            let batch = self
                .wallpaperd
                .send_batch(
                    &plan.entries(),
                    &state.engine,
                    &state.audio,
                    muted,
                    paused,
                    Some(change),
                )
                .await?;
            self.wallpaperd.set_batch(batch);
            self.layouts.sources.remember(&plan, None);
            self.layouts.offline = plan.offline;
            RuntimeLayout::committed(self)?
        } else {
            // A manual global choice can coexist with saved independent
            // overrides. Only the global choice was actually displayed.
            let active = self
                .wallpaperd
                .active
                .as_ref()
                .ok_or(WallpaperError::RendererBusy)?;
            let item = self
                .layouts
                .resolve_mirror(document, library, &active.item_key, &active.video_path)
                .await?;
            let live = self
                .wallpaperd
                .reapply_mirror(
                    change,
                    &item,
                    state,
                    muted,
                    paused,
                    RuntimeLayout::finite_source(state, None),
                )
                .await?;
            RuntimeLayout {
                pid: live.daemon_pid,
                generation: live.installed.ok_or(WallpaperError::RendererUnconfirmed)?,
                has_video: true,
                outputs: change
                    .targets()
                    .iter()
                    .map(|target| RuntimeOutput {
                        name: target.name.clone(),
                        global: target.global,
                        path: item.media_path.clone(),
                        kind: WallpaperKind::Video,
                        logical: target.logical,
                        physical: target.physical,
                        scale_120: target.scale_120,
                    })
                    .collect(),
                blank: Vec::new(),
                disconnected: Vec::new(),
                needs_reapply: false,
            }
        };
        self.retain_restrictions(document);
        self.state.paused = paused;
        self.effective_muted = muted;
        Ok(receipt)
    }
}
