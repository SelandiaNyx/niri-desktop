//! Unit test suite for `wallpaper_engine` controller orchestration, `selandia-wallpaperd`
//! NDJSON IPC, `mpvpaper` JSON IPC hot-swap, `linux-wallpaperengine` scene fallbacks, and
//! curated playlist scheduling.
//!
//! - **What this file owns**: Shared isolated temp-dir RAII fixture, Tokio runtime builder,
//!   synthetic `WallpaperItem` / `ManagedExternalRenderer` builders, and mock mpv IPC server/wait
//!   helpers reused across `tests/{mpv_ipc,playlist_and_scenes,wallpaperd_e2e}.rs`.
//! - **Explicitly does NOT own**: Production wallpaper logic or host-dependent side effects.

mod mpv_ipc;
mod playlist_and_scenes;
mod stage_e2e;
mod wallpaperd_e2e;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::external_backends::{ActiveExternalKind, ManagedExternalRenderer};
use super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use super::state::WallpaperFitMode;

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

pub(super) fn make_mock_mpv_renderer(
    child: tokio::process::Child,
    pid: u32,
    item_key: String,
    output_name: Option<String>,
    mpv_ipc_socket: Option<PathBuf>,
    spawned_at: Instant,
) -> ManagedExternalRenderer {
    ManagedExternalRenderer {
        kind: ActiveExternalKind::Mpvpaper,
        child,
        pid,
        item_key,
        scene_kind: WallpaperKind::Video,
        scene_args_fingerprint: Vec::new(),
        media_dims: Some((1920, 1080)),
        effective_mode: WallpaperFitMode::Cover,
        auto_probed_via_ipc: false,
        output_name,
        project_dir: None,
        assets_dir: None,
        mpv_ipc_socket,
        backdrop_fallback: None,
        spawned_at,
        last_eof_advance_attempt: None,
        paused_via_ipc: false,
        sigstopped: false,
    }
}

pub(super) async fn wait_for_recorded_cmd(received: &Arc<Mutex<Vec<String>>>, needle: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        if received.lock().unwrap().iter().any(|c| c.contains(needle)) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for mock mpv IPC command containing {needle}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub(super) async fn spawn_recording_mpv_server(
    sock_path: &Path,
    eof_reached_true: bool,
) -> (Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = UnixListener::bind(sock_path).unwrap();
    let received = Arc::new(Mutex::new(Vec::<String>::new()));
    let rec_srv = Arc::clone(&received);

    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&rec_srv);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(req)) = lines.next_line().await {
                    let is_eof_query = eof_reached_true && req.contains("eof-reached");
                    rec.lock().unwrap().push(req);
                    let reply = if is_eof_query {
                        "{\"data\":true,\"request_id\":0,\"error\":\"success\"}\n"
                    } else {
                        "{\"data\":null,\"request_id\":0,\"error\":\"success\"}\n"
                    };
                    if w.write_all(reply.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = w.flush().await;
                }
            });
        }
    });

    (received, server)
}
