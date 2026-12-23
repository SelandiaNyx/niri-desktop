//! Unit test suite for `wallpaper_engine` controller orchestration, `niridesk-wallpaperd`
//! NDJSON IPC, `niridesk-stage` delegation, Workshop preview fallback, and curated playlist scheduling.
//!
//! - **What this file owns**: Shared isolated temp-dir RAII fixture, Tokio runtime builder, and
//!   synthetic `WallpaperItem` builders reused across `tests/{playlist_and_scenes,stage_e2e,wallpaperd_e2e}.rs`.
//! - **Explicitly does NOT own**: Production wallpaper logic or host-dependent side effects.

mod playlist_and_scenes;
mod stage_e2e;
mod wallpaperd_e2e;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};

pub(super) struct TempTestDir(pub(super) PathBuf);

impl TempTestDir {
    pub(super) fn new(prefix: &str) -> Self {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn build_current_thread_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

pub(super) fn make_test_item(
    id: &str,
    kind: WallpaperKind,
    path: &Path,
    preview_path: Option<PathBuf>,
) -> WallpaperItem {
    WallpaperItem {
        id: id.to_string(),
        workshop_id: None,
        title: id.to_string(),
        kind,
        source: WallpaperSource::Local,
        canonical_key: path.to_string_lossy().into_owned(),
        project_dir: None,
        media_path: path.to_path_buf(),
        preview_path,
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 100,
        modified_unix_secs: 0,
    }
}
