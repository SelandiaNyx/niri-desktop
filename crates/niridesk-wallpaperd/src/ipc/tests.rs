//! Unit tests for `niridesk-wallpaperd` NDJSON IPC protocol and private socket binding.

use std::env;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::sync::atomic::Ordering;

use crate::fit::{WallpaperFitMode, WallpaperLayer};

use super::{
    BIND_STAGE_SEQ, IpcRequest, LoadRequest, SetFitModeRequest, WallpaperEvent,
    bind_private_socket, default_socket_path,
};

#[test]
fn ndjson_protocol_round_trips_all_requests_and_video_eof_event() {
    let requests = [
        IpcRequest::Ping,
        IpcRequest::Status,
        IpcRequest::Subscribe,
        IpcRequest::Shutdown,
        IpcRequest::Load(LoadRequest {
            path: "/wallpapers/miku.mp4".to_string(),
            output: Some("HDMI-A-1".to_string()),
            fit_mode: Some(WallpaperFitMode::Cover),
            finite_playback: Some(true),
            crossfade_ms: Some(300),
            ..LoadRequest::new("/wallpapers/miku.mp4")
        }),
        IpcRequest::SetPaused {
            paused: true,
            output: None,
        },
        IpcRequest::SetAudio {
            muted: Some(true),
            volume: Some(60),
            output: Some("HDMI-A-1".to_string()),
        },
        IpcRequest::SetSpeed {
            speed: 1.25,
            output: None,
        },
        IpcRequest::SetFitMode(SetFitModeRequest {
            fit_mode: WallpaperFitMode::Contain,
            align_x: Some(0.0),
            align_y: Some(-0.2),
            zoom: Some(1.1),
            bg_color: Some("#0b0f14".to_string()),
            blur_backdrop: Some(true),
            finite_playback: Some(true),
            output: None,
        }),
        IpcRequest::SetLayer {
            layer: WallpaperLayer::Bottom,
            output: None,
        },
    ];

    for req in &requests {
        let line = serde_json::to_string(req).unwrap();
        assert!(!line.contains('\n'));
        let decoded: IpcRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(&decoded, req);
    }

    let eof = WallpaperEvent::VideoEof {
        output: "HDMI-A-1".to_string(),
        path: "/wallpapers/miku.mp4".to_string(),
    };
    let eof_json = serde_json::to_string(&eof).unwrap();
    assert_eq!(
        eof_json,
        r#"{"event":"video_eof","output":"HDMI-A-1","path":"/wallpapers/miku.mp4"}"#
    );
    let decoded_eof: WallpaperEvent = serde_json::from_str(&eof_json).unwrap();
    assert_eq!(decoded_eof, eof);
}

#[tokio::test]
async fn bind_private_socket_refuses_regular_file_and_sets_0600_without_tmp_fallback() {
    let dir = env::temp_dir().join(format!(
        "niridesk-wp-ipc-unit-{}-{}",
        std::process::id(),
        BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // Non-socket regular file must NOT be unlinked.
    let regular = dir.join("not-a-socket");
    fs::write(&regular, b"keep-me").unwrap();
    assert!(bind_private_socket(&regular).await.is_err());
    assert_eq!(fs::read(&regular).unwrap(), b"keep-me");

    // Staged bind inside a shared directory still yields a `0o600` socket accepting connects.
    let sock = dir.join("wp.sock");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let listener = bind_private_socket(&sock).await.unwrap();
    let meta = fs::symlink_metadata(&sock).unwrap();
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.mode() & 0o777, 0o600);
    drop(listener);
    let _ = fs::remove_dir_all(&dir);

    // Default socket path must never fall back to shared `/tmp`.
    let def = default_socket_path();
    assert!(!def.starts_with("/tmp"));
}
