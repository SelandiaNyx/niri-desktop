//! Unit tests for `niridesk-wallpaperd` NDJSON IPC protocol, bounded framing, private socket
//! binding, async server loop, and `WallpaperdClient` / `WallpaperdSubscriber`.

mod limits_and_security;
mod protocol_and_paths;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use crate::crossfade::{DEFAULT_CROSSFADE_MS, MAX_CROSSFADE_MS};
use crate::fit::{WallpaperFitMode, WallpaperLayer};
use crate::image_decode::MediaKind;

use super::paths_and_types::MAX_IPC_LINE_BYTES;
use super::{BIND_STAGE_SEQ, DEFAULT_SOCKET_FILENAME, DaemonStatus, OutputStatus};

type IpcTestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

// Compile-time invariants covering protocol caps, defaults, and socket naming.
const _: () = {
    let name = DEFAULT_SOCKET_FILENAME.as_bytes();
    assert!(name.len() > 5);
    assert!(name[name.len() - 5] == b'.' && name[name.len() - 4] == b's');
    assert!(name[name.len() - 3] == b'o' && name[name.len() - 2] == b'c');
    assert!(name[name.len() - 1] == b'k');
    let mut i = 0;
    while i < name.len() {
        let b = name[i];
        assert!(b != b'/' && b != 0 && b > 0x20 && b < 0x7f);
        i += 1;
    }
    assert!(MAX_IPC_LINE_BYTES == 64 * 1024 && MAX_IPC_LINE_BYTES > name.len());
    assert!(DEFAULT_CROSSFADE_MS > 0 && DEFAULT_CROSSFADE_MS <= MAX_CROSSFADE_MS);
};

/// RAII temporary directory scoped under `std::env::temp_dir()`.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-wp-ipc-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create RAII temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sample_daemon_status(socket_path: &str) -> DaemonStatus {
    DaemonStatus {
        pid: 4242,
        version: "0.1.0".to_string(),
        socket_path: socket_path.to_string(),
        headless: true,
        default_hwdec: "auto-safe".to_string(),
        default_layer: WallpaperLayer::Background,
        crossfade_ms: DEFAULT_CROSSFADE_MS,
        outputs: vec![OutputStatus {
            name: "DP-1".to_string(),
            logical_width: 2560,
            logical_height: 1440,
            physical_width: 3840,
            physical_height: 2160,
            scale_120: 180,
            layer: WallpaperLayer::Bottom,
            active_path: Some("/wallpapers/scene.mp4".to_string()),
            media_kind: Some(MediaKind::Video),
            media_width: Some(3840),
            media_height: Some(2160),
            requested_fit_mode: WallpaperFitMode::Auto,
            effective_fit_mode: WallpaperFitMode::Cover,
            paused: false,
            muted: true,
            volume: 35,
            speed: 1.0,
            finite_playback: true,
            requested_hwdec: "auto-safe".to_string(),
            active_hwdec: Some("vaapi".to_string()),
            crossfade_active: false,
            frame_callbacks_active: true,
        }],
    }
}
