//! Modular Wallpaper Engine (`431960`), native Wayland video daemon (`selandia-wallpaperd`,
//! with automatic legacy `mpvpaper` fallback), static GPU backdrop library, playlist scheduler,
//! fullscreen/gaming/lock auto-pauser, and PipeWire smart muter facade for `selandia-sys`.
//!
//! Decomposed into five fault-isolated submodules under `crates/selandia-sys/src/wallpaper_engine/`:
//! - `state`: Lossless `~/.local/state/selandia-niri/wallpaper.json` schema, per-output connector
//!   overrides (`outputs.<connector>`), playlist queue operations, and `WallpaperFitMode` geometry.
//! - `scanner`: Strictly fixed `~/Pictures/Wallpapers` SHA-256 deduplicated import/scan, Steam
//!   `libraryfolders.vdf` discovery, and Steam Workshop `431960` `project.json` metadata parser.
//! - `scene_props`: Bounded, BOM/symlink-safe `project.json -> general.properties` parser for
//!   interactive `bool`/`slider`/`combo`/`color`/`textinput` scene controls.
//! - `policies`: Library filtering, Niri logical occlusion detector, PipeWire stream smart-mute
//!   decisions, and `PlaylistInterval`/`PlaylistOrder`/`PlaylistTrigger` scheduling & shuffle.
//! - `controller`: `WallpaperBackendController` orchestrating `selandia-wallpaperd` NDJSON IPC,
//!   `mpvpaper` JSON IPC hot-swap, `linux-wallpaperengine` launches, and dynamic DRM output lookup.
//!
//! This `mod.rs` owns ONLY `WallpaperError`, shared suite binary/file/atomic helpers, and full
//! backward-compatible `pub use` re-exports so `selandia-shell`, `selandia-studio`, `selandia-ctl`,
//! and external callers require zero import changes.

pub mod controller;
pub mod policies;
pub mod scanner;
pub mod scene_props;
pub mod state;

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub use selandia_wallpaperd::{
    LoadRequest as WallpaperdLoadRequest, SetFitModeRequest as WallpaperdSetFitModeRequest,
    WallpaperEvent as WallpaperdEvent, WallpaperFitMode as WallpaperdFitMode,
    WallpaperLayer as WallpaperdLayer, WallpaperdClient, WallpaperdSubscriber,
};
use thiserror::Error;

pub const STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID: &str = "431960";
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "svg", "gif"];
pub(crate) const VIDEO_EXTENSIONS: &[&str] = &["mp4", "webm", "mkv", "mov", "m4v", "avi"];

#[derive(Debug, Error)]
pub enum WallpaperError {
    #[error("wallpaper I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("wallpaper JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid wallpaper configuration: {0}")]
    InvalidConfig(String),
}

/// Resolve a Selandia suite binary (e.g. `selandia-wallpaperd`, `selandia-capture`) by checking
/// sibling to `current_exe()` first (so dev/release `target/` builds work seamlessly), then `$PATH`.
pub fn resolve_suite_binary(bin: &str) -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .map(|dir| dir.join(bin))
        .find(|p| is_executable_file(p))
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

pub(crate) fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(bin)))
}

pub(crate) fn atomic_write_private(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static WP_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper.json");
    for _ in 0..16 {
        let seq = WP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = parent.join(format!(".{base_name}.selandia-wp-tmp-{pid}-{nonce}-{seq}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp, target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create unique atomic temp file",
    ))
}

/// Read a Workshop `project.json` bounded to 2 MiB while rejecting symlinks (`O_NOFOLLOW`-style guard).
pub(crate) fn read_bounded_project_json(
    project_json_path: &Path,
) -> Option<(fs::Metadata, String)> {
    const MAX_PROJECT_JSON_BYTES: u64 = 2_000_000;
    let meta = fs::symlink_metadata(project_json_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_PROJECT_JSON_BYTES {
        return None;
    }
    let file = fs::File::open(project_json_path).ok()?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(MAX_PROJECT_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PROJECT_JSON_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some((meta, text))
}

pub use controller::{WallpaperBackendController, WallpaperPauseState, WallpaperRenderAction};
pub use policies::{
    PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter,
    compute_output_occlusion, filter_wallpaper_items, is_wallpaper_sink_input,
    should_auto_mute_wallpaper,
};
pub use scanner::{
    AspectCategory, WallpaperBackendsInstalled, WallpaperItem, WallpaperKind,
    WallpaperLibrarySnapshot, WallpaperResolution, WallpaperSource, WallpaperToolchain,
    deduplicate_local_wallpapers_dir, default_local_wallpapers_dir,
    describe_standalone_media_file, discover_steam_libraries, find_local_wallpaper_duplicates,
    import_file_to_local_wallpapers_dir, parse_vdf_library_paths, parse_workshop_project_dir,
    scan_wallpaper_library, scan_wallpaper_roots_isolated,
};
pub use scene_props::{
    ScenePropertyDef, ScenePropertyKind, ScenePropertyOption, parse_scene_properties,
};
pub use state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
    WallpaperOutputOverride, WallpaperPlaylistConfig, WallpaperPlaylistEntry,
    WallpaperRatingFilter, WallpaperSelectionEntry, WallpaperStateFile,
    compute_wallpaper_draw_rect, resolve_effective_fit_mode,
};
