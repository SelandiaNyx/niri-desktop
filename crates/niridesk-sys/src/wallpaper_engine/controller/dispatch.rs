//! Per-output wallpaper dispatch and live display propagation on [`WallpaperBackendController`].
//!
//! - **What this file owns**: `apply_wallpaper`, `apply_wallpaper_for_output`,
//!   `apply_video_via_wallpaperd`, `apply_video_wallpaper`, `apply_scene_preview`, and
//!   `apply_display_live`.
//! - **Explicitly does NOT touch**: pause/mute policy calculations (`policies_sync.rs`) or
//!   raw session proxy accessors (`session_proxies.rs`).

use std::path::{Path, PathBuf};

use super::super::WallpaperError;
use super::super::scanner::{WallpaperItem, WallpaperKind};
use super::super::stage_client::{is_stage_supported_image, to_stage_display_prefs};
use super::super::state::WallpaperDisplayPrefs;
use super::{WallpaperBackendController, WallpaperRenderAction};

impl WallpaperBackendController {
    async fn apply_video_via_wallpaperd(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let target_paused = self.screen_locked
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty();
        let finite_playback = super::RuntimeLayout::finite_source(&self.state, output_name);
        let engine_prefs = self.state.engine.clone();
        let audio_prefs = self.state.audio.clone();

        let effective_mute = self.effective_muted_for_live_display();

        let active_state = self
            .wallpaperd
            .send_load(
                item,
                output_name,
                output_dims,
                effective_display,
                &engine_prefs,
                &audio_prefs,
                effective_mute,
                finite_playback,
                target_paused,
                preview.clone(),
            )
            .await?;
        let pid = active_state.pid;

        // Tear down any prior renderer ONLY AFTER `niridesk-wallpaperd` Load succeeds (zero black flash).
        self.state.paused = target_paused;
        self.effective_muted = effective_mute;
        self.wallpaperd.set_active(active_state);
        self.stage.retire_default_for_replacement().await;
        self.stage.clear_wallpaper_or_shutdown(false).await;
        self.record_selection(item.canonical_key.clone(), "live", preview.as_deref());

        Ok(WallpaperRenderAction::NativeWallpaperd {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Activate `item` using native `niridesk-stage` / GTK4 crossfade for static images,
    /// native `niridesk-wallpaperd` for videos, and high-res static previews for Workshop scenes.
    pub async fn apply_wallpaper(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        assets_dir: Option<&Path>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        self.apply_wallpaper_for_output(item, output_name, None, assets_dir)
            .await
    }

    /// Activate `item` with explicit output resolution `(width, height)` for accurate `auto` aspect adaptation.
    pub async fn apply_wallpaper_for_output(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        assets_dir: Option<&Path>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        self.apply_with_image_preparation(item, output_name, output_dims, assets_dir, async |_| {
            Ok(())
        })
        .await
    }

    /// A native image client can prepare a GTK fallback before the prior
    /// layer is released. Stage keeps first refusal and decodes independently.
    /// The callback runs at most once, never on the actual video path, and
    /// may retain the resulting pixels for the UI without a second open.
    pub async fn apply_with_image_preparation(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        _assets_dir: Option<&Path>,
        prepare: impl AsyncFnOnce(PathBuf) -> Result<(), WallpaperError>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let effective_display = self
            .state
            .effective_display_for_output(Some(&item.canonical_key), output_name);
        let preview = item.effective_preview_image().map(Path::to_path_buf);
        match item.kind {
            WallpaperKind::Image => {
                self.wallpaperd.check_handoff().await?;
                if self.stage.is_enabled()
                    && is_stage_supported_image(&item.media_path)
                    && item.media_path.is_file()
                    && self.stage.is_available().await
                {
                    let stage_display = to_stage_display_prefs(&effective_display);
                    match self
                        .stage
                        .send_load(
                            &item.canonical_key,
                            &item.media_path,
                            output_name,
                            stage_display,
                        )
                        .await
                    {
                        Ok(pid) => {
                            if !self.wallpaperd.shutdown(true).await {
                                self.stage.clear_wallpaper_or_shutdown(false).await;
                                return Err(WallpaperError::RendererBusy);
                            }
                            self.record_selection(
                                item.media_path.to_string_lossy().into_owned(),
                                "preview",
                                preview.as_deref(),
                            );
                            return Ok(WallpaperRenderAction::NativeStage {
                                pid,
                                image_path: item.media_path.clone(),
                            });
                        }
                        Err(
                            err @ (WallpaperError::RendererBusy
                            | WallpaperError::RendererUnconfirmed),
                        ) => {
                            return Err(err);
                        }
                        Err(_) => {
                            tracing::warn!(
                                "niridesk-stage LoadWallpaper failed; falling back to GTK4 crossfade"
                            );
                        }
                    }
                }
                prepare(item.media_path.clone()).await?;
                self.handoff_to_gtk().await?;
                self.record_selection(
                    item.media_path.to_string_lossy().into_owned(),
                    "preview",
                    preview.as_deref(),
                );
                Ok(WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: item.media_path.clone(),
                })
            }
            WallpaperKind::Video => {
                self.apply_video_wallpaper(
                    item,
                    output_name,
                    output_dims,
                    &effective_display,
                    preview,
                    prepare,
                )
                .await
            }
            WallpaperKind::Scene | WallpaperKind::Web => {
                self.apply_scene_preview(item, preview, prepare).await
            }
        }
    }

    async fn apply_video_wallpaper(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
        prepare: impl AsyncFnOnce(PathBuf) -> Result<(), WallpaperError>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        self.stage.check_release().await?;
        if self.wallpaperd.is_available().await {
            if !item.media_path.is_file() {
                return Err(WallpaperError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("video wallpaper not found: {}", item.media_path.display()),
                )));
            }
            match self
                .apply_video_via_wallpaperd(
                    item,
                    output_name,
                    output_dims,
                    effective_display,
                    preview.clone(),
                )
                .await
            {
                Ok(action) => return Ok(action),
                Err(
                    err @ (WallpaperError::RendererBusy
                    | WallpaperError::RendererRejected
                    | WallpaperError::RendererUnconfirmed),
                ) => return Err(err),
                Err(_) => {
                    // Renderer errors may contain paths or protocol input.
                    tracing::warn!("video load failed");
                }
            }
        }

        // Without an actual preview there is no successor. Leave the
        // current layer and persisted selection alone, even if either
        // service has changed owners during the failed request.
        let Some(image) = preview.as_ref() else {
            return Err(WallpaperError::Io(std::io::Error::other(
                "video unavailable and no fallback preview was found",
            )));
        };
        prepare(image.clone()).await?;
        self.handoff_to_gtk().await?;
        self.record_selection(item.canonical_key.clone(), "preview", preview.as_deref());
        Ok(WallpaperRenderAction::FallbackPreview {
            preview_path: preview,
            missing_backend: "niridesk-wallpaperd".to_string(),
            status_zh: "无法播放视频，已切换到静态预览图。".to_string(),
            status_en: "Could not play the video. Showing the still preview.".to_string(),
            install_hint_command: String::new(),
        })
    }

    async fn apply_scene_preview(
        &mut self,
        item: &WallpaperItem,
        preview: Option<PathBuf>,
        prepare: impl AsyncFnOnce(PathBuf) -> Result<(), WallpaperError>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        if let Some(image) = preview.as_ref() {
            prepare(image.clone()).await?;
        } else if item.preview_path.is_some() {
            return Err(WallpaperError::RendererRejected);
        }
        self.handoff_to_gtk().await?;
        self.record_selection(item.canonical_key.clone(), "preview", preview.as_deref());
        if let Some(preview_img) = preview {
            return Ok(WallpaperRenderAction::NativeGtkCrossfade {
                image_path: preview_img,
            });
        }
        Ok(WallpaperRenderAction::FallbackPreview {
            preview_path: None,
            missing_backend: String::new(),
            status_zh: "创意工坊场景未包含静态预览图，已回退默认背景".to_string(),
            status_en: "Workshop scene has no static preview image; using default backdrop"
                .to_string(),
            install_hint_command: String::new(),
        })
    }

    /// Undoing a first selection may restore a document with no wallpaper.
    /// Only release a verified owned renderer. The Shell provides its
    /// procedural background and never guesses a fallback media path.
    pub async fn apply_default_backdrop(&mut self) -> Result<(), WallpaperError> {
        self.handoff_to_gtk().await?;
        self.state.selection = None;
        Ok(())
    }

    /// A selected GTK image has already passed the client preparation gate.
    /// An intentional procedural backdrop does not need an image file.
    async fn handoff_to_gtk(&mut self) -> Result<(), WallpaperError> {
        self.stage.check_release().await?;
        self.wallpaperd.check_handoff().await?;
        if !self.wallpaperd.shutdown(true).await {
            return Err(WallpaperError::RendererBusy);
        }
        self.stage.retire_default_for_replacement().await;
        self.stage.clear_wallpaper_or_shutdown(true).await;
        Ok(())
    }

    /// Push updated display scaling, alignment, zoom, background color, audio, speed, and
    /// finite-playback mode instantaneously over NDJSON IPC to `niridesk-wallpaperd` / `niridesk-stage`.
    pub async fn apply_display_live(&mut self, output_dims: Option<(u32, u32)>) -> bool {
        if let Some((item_key, output_name)) = self.wallpaperd.active_target() {
            let display = self
                .state
                .effective_display_for_output(Some(&item_key), output_name.as_deref());
            let finite_playback =
                super::RuntimeLayout::finite_source(&self.state, output_name.as_deref());
            let effective_mute = self.effective_muted_for_live_display();
            self.effective_muted = effective_mute;
            let engine_prefs = self.state.engine.clone();
            let volume = self.state.audio.clamped_volume();
            return self
                .wallpaperd
                .apply_display_live(
                    output_name,
                    &display,
                    &engine_prefs,
                    volume,
                    effective_mute,
                    finite_playback,
                    output_dims,
                )
                .await;
        }

        if self.stage.is_active()
            && let Some((item_key, output_name)) = self.stage.active_target()
        {
            let display = self
                .state
                .effective_display_for_output(Some(&item_key), output_name.as_deref());
            return self
                .stage
                .set_display_prefs(to_stage_display_prefs(&display))
                .await
                .is_ok();
        }
        false
    }
}
