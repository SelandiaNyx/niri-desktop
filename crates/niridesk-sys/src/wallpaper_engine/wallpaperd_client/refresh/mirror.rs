//! Preserve the old single-source wire protocol. Initial discovery needs
//! only Status. Automatic recovery additionally requires real Wayland globals
//! on the same owner, both before preparing and when confirming the display.

use niridesk_ipc::wallpaper::{ManagedOutput, ManagedState, MediaKind, OutputStatus};

use super::super::lifecycle::Playback;
use super::super::sanitize::{sanitize_hwdec_pref, validate_runtime_socket_path};
use super::super::{ActiveWallpaperdState, WallpaperdSession, to_wallpaperd_layer};
use super::{OutputChange, RendererBusy, RendererUnconfirmed, WallpaperError};
use crate::wallpaper_engine::{
    WallpaperItem, WallpaperKind, WallpaperStateFile, resolve_effective_fit_mode,
};

#[derive(PartialEq, Eq)]
pub(in crate::wallpaper_engine::wallpaperd_client) struct Surface {
    name: String,
    logical: [u32; 2],
    physical: [u32; 2],
    scale_120: u32,
}

impl Surface {
    pub(in crate::wallpaper_engine::wallpaperd_client) fn snapshot(
        outputs: &[OutputStatus],
    ) -> Vec<Self> {
        let mut surfaces = outputs
            .iter()
            .map(|out| Self {
                name: out.name.clone(),
                logical: [out.logical_width, out.logical_height],
                physical: [out.physical_width, out.physical_height],
                scale_120: out.scale_120,
            })
            .collect::<Vec<_>>();
        surfaces.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        surfaces
    }

    pub(in crate::wallpaper_engine::wallpaperd_client) fn matches(
        &self,
        target: &ManagedOutput,
    ) -> bool {
        self.name == target.name
            && self.logical == target.logical
            && self.physical == target.physical
            && self.scale_120 == target.scale_120
    }
}

pub(in crate::wallpaper_engine::wallpaperd_client) struct Binding {
    pub(super) installed: u64,
    surfaces: Vec<Surface>,
    // Never use a made-up global for an older renderer. After a recovery
    // transaction all real globals are available and must remain exact.
    targets: Option<Vec<ManagedOutput>>,
}

impl Binding {
    pub(in crate::wallpaper_engine::wallpaperd_client) fn tracks_globals(&self) -> bool {
        self.targets.is_some()
    }

    pub(in crate::wallpaper_engine::wallpaperd_client) fn has_name(&self, name: &str) -> bool {
        self.surfaces.iter().any(|s| s.name == name)
    }

    pub(in crate::wallpaper_engine::wallpaperd_client) fn new(
        installed: u64,
        surfaces: Vec<Surface>,
        change: Option<&OutputChange>,
    ) -> Self {
        Self {
            installed,
            surfaces,
            targets: change.map(|change| change.targets.clone()),
        }
    }
}

impl ActiveWallpaperdState {
    pub(in crate::wallpaper_engine::wallpaperd_client) fn matches_mirror(
        &self,
        observed: &[(ManagedOutput, OutputStatus)],
    ) -> Result<bool, WallpaperError> {
        let binding = self.binding.as_ref().ok_or(RendererUnconfirmed)?;
        let mut same = observed.len() == binding.surfaces.len();
        for (target, out) in observed {
            let index = binding
                .surfaces
                .binary_search_by(|old| old.name.cmp(&target.name))
                .ok();
            same &= index.is_some_and(|i| binding.surfaces[i].matches(target));
            if let Some(path) = &out.active_path {
                // A fresh target must still be blank. Never take over another
                // installation simply because the video path happened to match.
                let index = index.ok_or(RendererUnconfirmed)?;
                if self.video_path.to_str() != Some(path)
                    || out.media_kind != Some(MediaKind::Video)
                    || out.media_width.unwrap_or(0) == 0
                    || out.media_height.unwrap_or(0) == 0
                    || binding
                        .targets
                        .as_ref()
                        .is_some_and(|old| old.get(index).is_none_or(|o| o.global != target.global))
                {
                    return Err(RendererUnconfirmed);
                }
            }
        }
        Ok(same)
    }
}

impl WallpaperdSession {
    pub(crate) async fn reapply_mirror(
        &mut self,
        change: &OutputChange,
        item: &WallpaperItem,
        state: &WallpaperStateFile,
        muted: bool,
        paused: bool,
        finite_playback: bool,
    ) -> Result<ManagedState, WallpaperError> {
        let active = self.active.as_ref().ok_or(RendererBusy)?;
        if active.output_name.is_some()
            || active.item_key != item.canonical_key
            || item.kind != WallpaperKind::Video
            || active.video_path.as_os_str() != item.media_path.as_os_str()
        {
            return Err(RendererBusy);
        }
        validate_runtime_socket_path(&self.socket)?;
        let display = state.effective_display_for(Some(&item.canonical_key));
        let load = Playback {
            engine_prefs: &state.engine,
            audio: &state.audio,
            effective_muted: muted,
            target_paused: paused,
            finite_playback,
        }
        .load(item, None, &display, active.backdrop_fallback.as_deref())?;
        let layer = to_wallpaperd_layer(&state.engine);
        let hwdec = sanitize_hwdec_pref(&state.engine);
        let fade = load.crossfade_ms.unwrap_or_default();
        let (known, binding) = self
            .present_video(layer, &hwdec, fade, load, Some(change))
            .await?;
        let active = self.active.as_mut().ok_or(RendererUnconfirmed)?;
        active.binding = Some(binding);
        active.effective_mode =
            resolve_effective_fit_mode(display.fit_mode(), item.dimensions, None);
        active.layer = layer;
        active.last_eof_advance_attempt = None;
        active.paused = paused;
        self.installation = std::sync::Arc::new(());
        Ok(known)
    }
}
