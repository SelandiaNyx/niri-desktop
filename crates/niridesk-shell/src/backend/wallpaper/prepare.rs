//! Keep a real, bounded GTK image ready before the controller releases a
//! prior renderer. The worker owns one decode permit through delivery, so
//! a blocked decoder or stalled event queue cannot accumulate full images.

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use niridesk_sys::{WallpaperError, WallpaperItem, WallpaperRenderAction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use super::WallpaperWorker;
use super::helpers::dispatch_wallpaper_render_action;
use crate::state::UiEvent;
use crate::surfaces::wallpaper::decode_wallpaper_texture_bounded;

pub(super) struct Presentation {
    action: WallpaperRenderAction,
    pixels: Option<Pixels>,
}

struct Pixels {
    path: PathBuf,
    texture: gdk4::Texture,
    credit: OwnedSemaphorePermit,
}

async fn prepare(path: PathBuf, budget: Arc<Semaphore>) -> Result<Pixels, WallpaperError> {
    // A stalled decoder keeps its permit until the actual task ends.
    // Include the queue delay in one deadline and do not leak late results
    // into another choice. At most one full texture awaits the UI.
    tokio::time::timeout(Duration::from_millis(1600), async move {
        let credit = budget
            .acquire_owned()
            .await
            .map_err(|_| WallpaperError::RendererUnconfirmed)?;
        tokio::task::spawn_blocking(move || {
            let texture =
                decode_wallpaper_texture_bounded(&path).ok_or(WallpaperError::RendererRejected)?;
            Ok(Pixels {
                path,
                texture,
                credit,
            })
        })
        .await
        .map_err(|_| WallpaperError::RendererRejected)?
    })
    .await
    .map_err(|_| WallpaperError::RendererUnconfirmed)?
}

impl WallpaperWorker {
    pub(super) async fn apply_checked(
        &mut self,
        item: &WallpaperItem,
        output: Option<&str>,
        dims: Option<(u32, u32)>,
        assets: Option<&Path>,
    ) -> Result<Presentation, WallpaperError> {
        let budget = Arc::clone(&self.image_budget);
        let mut pixels = None;
        let action = self
            .controller
            .apply_with_image_preparation(item, output, dims, assets, async |path| {
                pixels = Some(prepare(path, Arc::clone(&budget)).await?);
                Ok(())
            })
            .await?;
        Ok(Presentation { action, pixels })
    }
}

impl Presentation {
    pub(super) fn publish(self, sender: &mpsc::UnboundedSender<UiEvent>) {
        let Some(pixels) = self.pixels else {
            dispatch_wallpaper_render_action(self.action, sender);
            return;
        };
        let fallback_notice = match self.action {
            WallpaperRenderAction::FallbackPreview {
                status_zh,
                status_en,
                ..
            } => Some((status_zh, status_en)),
            _ => None,
        };
        let _ = sender.send(UiEvent::WallpaperPrepared {
            image_path: pixels.path,
            texture: pixels.texture,
            credit: Arc::new(pixels.credit),
            fallback_notice,
        });
    }
}
