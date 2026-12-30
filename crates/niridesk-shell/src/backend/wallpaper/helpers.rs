//! Pure helpers, disk wallpaper fallback resolver, and `wallpaper.json` mtime sync for
//! `backend/wallpaper/`.
//!
//! ## What This Module Owns
//! - [`current_unix_ms`] (overflow-safe `try_from` clamping to `u64::MAX`).
//! - [`sync_wp_controller_prefs_from_disk_if_changed`] (mtime-guarded `spawn_blocking` reload).
//! - Split library lookup ([`find_wallpaper_item_in_library`]) and blocking disk fallback
//!   ([`resolve_wallpaper_item_from_disk`]) so `WallpaperWorker` never performs filesystem I/O
//!   while holding the library `RwLock` or blocking a Tokio worker thread.
//! - [`resolve_wallpaper_item_for_path`] and [`dispatch_wallpaper_render_action`].
//!
//! ## What This Module Does NOT Own
//! - `WallpaperWorker` orchestration (`mod.rs`) or Stage IPC (`stage_bridge.rs`).

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_sys::{
    WallpaperBackendController, WallpaperItem, WallpaperLibrarySnapshot, WallpaperRenderAction,
    WallpaperStateFile, parse_workshop_project_dir, wallpaper_engine::describe_standalone_media_file,
};
use tokio::sync::mpsc;

use crate::state::UiEvent;

use super::super::file_mtime_if_changed;

pub(super) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) async fn sync_wp_controller_prefs_from_disk_if_changed(
    ctrl: &mut WallpaperBackendController,
    last_mtime: &mut Option<SystemTime>,
) {
    let disk_path = WallpaperStateFile::default_path();
    // Stage the timestamp locally. A failed parse must not make a broken
    // preference file look current to a later explicit reload.
    let mut candidate = *last_mtime;
    if file_mtime_if_changed(&disk_path, &mut candidate).await
        && let Ok(document) = ctrl.read_preferences().await
    {
        // A failed reviewed replacement may already be on disk. Do not
        // apply its audio or playlist to the previously accepted player.
        ctrl.retain_restrictions(&document);
        *last_mtime = candidate;
    }
}

#[cfg(test)]
async fn reload_from(ctrl: &mut WallpaperBackendController, disk_path: std::path::PathBuf) -> bool {
    let Ok(Ok(fresh)) = tokio::task::spawn_blocking(move || {
        niridesk_sys::wallpaper_engine::WallpaperDocument::open(&disk_path)
    })
    .await
    else {
        return false;
    };
    ctrl.adopt_preferences(fresh).is_ok()
}

/// Fast, allocation-minimal in-memory lookup against a scanned [`WallpaperLibrarySnapshot`].
pub(super) fn find_wallpaper_item_in_library(
    raw_path: &str,
    lib: &WallpaperLibrarySnapshot,
) -> Option<WallpaperItem> {
    if raw_path.trim().is_empty() {
        return None;
    }
    let path = Path::new(raw_path);
    let mut candidates = lib.items.iter().filter(|it| {
        it.canonical_key == raw_path
            || it.media_path.as_os_str() == path.as_os_str()
            || (!path.is_absolute() && (it.id == raw_path || it.workshop_id.as_deref() == Some(raw_path)))
    });
    let first = candidates.next()?;
    // Ambiguous short IDs cannot authorize one of several media files.
    if candidates.any(|other| other.media_path != first.media_path ||
        other.kind != first.kind || other.canonical_key != first.canonical_key) {
        return None;
    }
    Some(first.clone())
}

/// Synchronous filesystem fallback resolver intended to run inside `tokio::task::spawn_blocking`
/// after releasing the library `RwLock`.
pub(super) fn resolve_wallpaper_item_from_disk(
    raw_path: &str,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let path = Path::new(raw_path);
    if !path.is_absolute() || raw_path.chars().any(char::is_control)
        || path.components().any(|p| p == std::path::Component::ParentDir) {
        return None;
    }
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.is_dir() {
        // Only selecting the directory itself opts into its manifest.
        return parse_workshop_project_dir(path, &path.join("project.json"), state);
    }
    describe_standalone_media_file(path, state)
}

#[cfg(test)]
pub(in crate::backend) fn resolve_wallpaper_item_for_path(
    raw_path: &str,
    lib: &WallpaperLibrarySnapshot,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    find_wallpaper_item_in_library(raw_path, lib)
        .or_else(|| resolve_wallpaper_item_from_disk(raw_path, state))
}

pub(in crate::backend) fn dispatch_wallpaper_render_action(
    action: WallpaperRenderAction,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    match action {
        WallpaperRenderAction::NativeGtkCrossfade { image_path } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: Some(image_path),
                external_active: false,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::NativeStage { image_path, .. } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: Some(image_path),
                external_active: true,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::NativeWallpaperd {
            video_path,
            backdrop_fallback,
            ..
        } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: backdrop_fallback,
                external_active: true,
                fallback_notice: None,
            });
            // A preview is presentation-only. Publish the real media path
            // once the renderer has acknowledged the request.
            let _ = ui_tx.send(UiEvent::WallpaperVideoPlaying(
                video_path.to_string_lossy().into_owned(),
            ));
        }
        WallpaperRenderAction::FallbackPreview {
            preview_path,
            status_zh,
            status_en,
            ..
        } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: preview_path,
                external_active: false,
                fallback_notice: Some((status_zh, status_en)),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use niridesk_sys::fs_safe::transaction::PrivateStage;
    use std::fs;

    use niridesk_sys::{WallpaperKind, WallpaperLibrarySnapshot, WallpaperStateFile};

    use super::{resolve_wallpaper_item_for_path, resolve_wallpaper_item_from_disk};

    #[tokio::test]
    async fn explicit_reload_rejects_corruption_and_reads_repaired_data_with_the_same_time() {
        let dir = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let file = dir.path().join("wallpaper.json");
        let mut ctrl = super::WallpaperBackendController::new(&file, WallpaperStateFile::default());
        ctrl.state_mut().manual_paused = true;
        fs::write(&file, b"{bad").unwrap();
        let time = fs::metadata(&file).unwrap().modified().unwrap();
        assert!(!super::reload_from(&mut ctrl, file.clone()).await);
        assert!(ctrl.state().manual_paused);
        assert_eq!(fs::read(&file).unwrap(), b"{bad");
        fs::write(&file, br#"{"manual_paused":false}"#).unwrap();
        fs::File::open(&file).unwrap().set_modified(time).unwrap();
        assert!(super::reload_from(&mut ctrl, file).await);
        assert!(!ctrl.state().manual_paused);
    }

    #[test]
    fn accepted_video_publishes_preview_and_confirmed_media_separately() {
        use super::{UiEvent, WallpaperRenderAction, dispatch_wallpaper_render_action};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        dispatch_wallpaper_render_action(
            WallpaperRenderAction::NativeWallpaperd {
                pid: 12,
                video_path: "accepted.mp4".into(),
                backdrop_fallback: Some("preview.png".into()),
            },
            &tx,
        );
        assert!(
            matches!(rx.try_recv(), Ok(UiEvent::WallpaperBackdropUpdated {
            image_path: Some(p), external_active: true, fallback_notice: None
        }) if p == std::path::Path::new("preview.png"))
        );
        assert!(matches!(
            rx.try_recv(), Ok(UiEvent::WallpaperVideoPlaying(p)) if p == "accepted.mp4"
        ));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn resolve_wallpaper_item_from_disk_handles_missing_video_image_and_library_hit() {
        let state = WallpaperStateFile::default();
        assert!(resolve_wallpaper_item_from_disk("", &state).is_none());
        assert!(resolve_wallpaper_item_from_disk("   ", &state).is_none());

        let dir_guard = PrivateStage::in_runtime("wp-resolve-test").unwrap();
        let dir = dir_guard.path().to_owned();

        let missing = dir.join("nope.png");
        assert!(resolve_wallpaper_item_from_disk(missing.to_str().unwrap(), &state).is_none());

        let mp4 = dir.join("loop.mp4");
        fs::write(&mp4, b"fake-mp4").unwrap();
        let vid = resolve_wallpaper_item_from_disk(mp4.to_str().unwrap(), &state)
            .expect("resolve local mp4");
        assert_eq!(vid.kind, WallpaperKind::Video);
        assert_eq!(vid.preview_path, None);

        let png = dir.join("still.png");
        fs::write(&png, b"fake-png").unwrap();
        let img = resolve_wallpaper_item_from_disk(png.to_str().unwrap(), &state)
            .expect("resolve local png");
        assert_eq!(img.kind, WallpaperKind::Image);
        assert_eq!(img.preview_path, Some(png.clone()));

        let other = dir.join("neighbour.mp4");
        fs::write(&other, b"another video").unwrap();
        fs::write(dir.join("project.json"), r#"{"type":"video","file":"neighbour.mp4","title":"Example"}"#).unwrap();
        let direct = resolve_wallpaper_item_from_disk(mp4.to_str().unwrap(), &state).unwrap();
        assert_eq!(direct.media_path, mp4);
        assert_eq!(direct.canonical_key, mp4.to_str().unwrap());
        let project = resolve_wallpaper_item_from_disk(dir.to_str().unwrap(), &state).unwrap();
        assert_eq!(project.media_path, other);
        let link = dir.join("link.mp4");
        std::os::unix::fs::symlink(&mp4, &link).unwrap();
        assert!(resolve_wallpaper_item_from_disk(link.to_str().unwrap(), &state).is_none());
        assert!(resolve_wallpaper_item_from_disk("relative.mp4", &state).is_none());

        // Library hit must take precedence without falling back to disk.
        let mut lib_item = img.clone();
        lib_item.title = "FromLibrary".to_string();
        lib_item.canonical_key = "lib-key-1".to_string();
        let lib = WallpaperLibrarySnapshot {
            items: vec![lib_item],
            ..WallpaperLibrarySnapshot::default()
        };
        let hit = resolve_wallpaper_item_for_path("lib-key-1", &lib, &state)
            .expect("resolve library hit");
        assert_eq!(hit.title, "FromLibrary");
    }
}
