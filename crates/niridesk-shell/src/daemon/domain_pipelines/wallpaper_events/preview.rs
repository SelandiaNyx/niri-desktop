//! Ephemeral Shell sessions have no wallpaper worker. Defer publishing a
//! static preview until its own bounded decode succeeds. A later request
//! supersedes an older preview even when the same filename is selected.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use super::{ShellCoordinator, UiEvent, bump_wallpaper_seq, handle_wallpaper_ui_event};
use crate::surfaces::wallpaper::decode_wallpaper_texture_bounded;
use niridesk_ipc::WallpaperResult;

pub(super) fn queue(
    coord: &Rc<RefCell<ShellCoordinator>>,
    guard: &mut ShellCoordinator,
    path: PathBuf,
    index: Option<usize>,
) {
    let seq = bump_wallpaper_seq(guard);
    let request = guard.wallpaper.begin_request(index.is_some());
    let budget = guard.wallpaper.preview_budget();
    let owner = Rc::downgrade(coord);
    glib::MainContext::default().spawn_local(async move {
        let current = || {
            owner.upgrade().is_some_and(|rc| {
                let guard = rc.borrow();
                guard.model.ephemeral
                    && guard.surface_unmap_seq.get("niridesk-wallpaper").copied() == Some(seq)
            })
        };
        let decoded = glib::future_with_timeout(Duration::from_millis(1600), async {
            let credit = budget.acquire_owned().await.ok()?;
            if !current() {
                return None;
            }
            let source = path.clone();
            gio::spawn_blocking(move || {
                let texture = decode_wallpaper_texture_bounded(&source)?;
                Some((texture, Arc::new(credit)))
            })
            .await
            .ok()
            .flatten()
        })
        .await;
        if !current() {
            return;
        }
        let Some(owner) = owner.upgrade() else {
            return;
        };
        let result = match decoded {
            Ok(Some((texture, credit))) => {
                if let Some(index) = index {
                    owner.borrow_mut().model.wallpaper_idx = index;
                }
                handle_wallpaper_ui_event(
                    &owner,
                    UiEvent::WallpaperPrepared {
                        image_path: path,
                        texture,
                        credit,
                        fallback_notice: None,
                    },
                );
                WallpaperResult::Accepted
            }
            Ok(None) => WallpaperResult::Failed,
            Err(_) => WallpaperResult::Unconfirmed,
        };
        handle_wallpaper_ui_event(
            &owner,
            UiEvent::WallpaperRequestFinished { request, result },
        );
    });
}
