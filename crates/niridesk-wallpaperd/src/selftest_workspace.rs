//! Offline diagnostics for the standalone wallpaper daemon only.
//! The PNG has its own sealed input tree. The NDJSON server and the private
//! directory have independent cleanup owners. Run even failed exchanges
//! through server shutdown before releasing the enclosing directory.

use std::io;
use std::path::Path;
use std::time::Duration;

use niridesk_fs::{
    effective_uid,
    sockets::SocketWorkspace,
    transaction::{Directory, PrivateStage},
};
use niridesk_wallpaperd::{
    HeadlessDaemonHarness, LoadRequest, MediaKind, SetFitModeRequest, WallpaperEvent,
    WallpaperFitMode, WallpaperLayer, WallpaperdClient, build_test_png_2x2, classify_media_path,
    decode_static_image,
};

#[cfg(test)]
mod tests;

const SOCKET: &str = "selftest.sock";

pub(super) fn prepare() -> Result<SocketWorkspace, String> {
    let workspace = SocketWorkspace::for_listener()
        .map_err(|e| format!("private IPC test directory unavailable: {e}"))?;
    png(&workspace, Path::new("probe.png"))?;
    Ok(workspace)
}

// Some pixbuf loaders canonicalize /proc/self/fd/N and then try to reopen
// the kernel's "(deleted)" memfd display name. Supply a named file instead.
// The PNG guard knows its exact input and permits no replacement or sibling.
fn image_stage(workspace: &SocketWorkspace, name: &Path) -> io::Result<PrivateStage> {
    workspace.verify()?;
    let mut image = Directory::open(workspace.path(), effective_uid())?.private_stage("png")?;
    image.create_input(name, &build_test_png_2x2())?;
    image.seal()?;
    workspace.verify()?;
    Ok(image)
}

fn png(workspace: &SocketWorkspace, name: &Path) -> Result<(), String> {
    let image =
        image_stage(workspace, name).map_err(|e| format!("failed to prepare test PNG: {e}"))?;
    let path = image.path().join(name);
    if classify_media_path(&path) != MediaKind::Image {
        return Err("test PNG format was not recognized".into());
    }
    image
        .verify()
        .map_err(|e| format!("test PNG changed: {e}"))?;
    let decoded =
        decode_static_image(&path).map_err(|e| format!("static image decode failed: {e}"))?;
    image
        .verify()
        .map_err(|e| format!("test PNG changed: {e}"))?;
    if decoded.width != 2
        || decoded.height != 2
        || decoded.rgba
            != [
                0x39, 0xc5, 0xbb, 0xff, 0xff, 0x00, 0x88, 0xff, 0x11, 0x22, 0x33, 0xff, 0xff, 0xff,
                0xff, 0xff,
            ]
    {
        return Err(format!(
            "unexpected decoded PNG pixels or geometry {}x{} ({} bytes)",
            decoded.width,
            decoded.height,
            decoded.rgba.len()
        ));
    }
    Ok(())
}

pub(super) async fn ipc(workspace: SocketWorkspace) -> Result<(), String> {
    workspace
        .verify()
        .map_err(|e| format!("IPC test directory changed: {e}"))?;
    let harness = HeadlessDaemonHarness::start(workspace.join(SOCKET))
        .await
        .map_err(|e| format!("headless IPC start failed: {e}"))?;
    let result = exchange(&workspace, &harness).await;
    // Do not detach the server on a failed assertion. No raw unlink, even
    // after a timeout. The publication alone owns the socket identity.
    harness.stop().await;
    result?;
    workspace
        .verify()
        .map_err(|e| format!("IPC test directory changed: {e}"))?;
    match std::fs::symlink_metadata(workspace.join(SOCKET)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err("IPC test socket was replaced or could not be retired".into()),
    }
}

async fn exchange(
    workspace: &SocketWorkspace,
    harness: &HeadlessDaemonHarness,
) -> Result<(), String> {
    workspace
        .verify()
        .map_err(|e| format!("IPC test directory changed: {e}"))?;
    let client = WallpaperdClient::new(harness.socket_path());

    let (pid, _) = client
        .ping()
        .await
        .map_err(|e| format!("IPC Ping failed: {e}"))?;
    if pid != std::process::id() {
        return Err(format!("IPC Ping PID mismatch: got {pid}"));
    }

    let mut subscriber = client
        .subscribe()
        .await
        .map_err(|e| format!("IPC Subscribe failed: {e}"))?;

    let mut load = LoadRequest::new("/wallpapers/selftest-4k.mp4");
    load.fit_mode = Some(WallpaperFitMode::Auto);
    load.finite_playback = Some(true);
    client
        .load(load)
        .await
        .map_err(|e| format!("IPC Load failed: {e}"))?;

    let loaded_ev = tokio::time::timeout(Duration::from_secs(2), subscriber.next_event())
        .await
        .map_err(|_| "timed out waiting for MediaLoaded event".to_string())?
        .map_err(|e| format!("subscriber read failed: {e}"))?;
    if !matches!(
        loaded_ev,
        Some(WallpaperEvent::MediaLoaded {
            kind: MediaKind::Video,
            ..
        })
    ) {
        return Err(format!("expected MediaLoaded event, got {loaded_ev:?}"));
    }

    client
        .set_paused(true, None)
        .await
        .map_err(|e| format!("IPC SetPaused failed: {e}"))?;
    let paused = tokio::time::timeout(Duration::from_secs(2), subscriber.next_event())
        .await
        .map_err(|_| "timed out waiting for PausedChanged event".to_string())?
        .map_err(|e| format!("subscriber read failed: {e}"))?;
    if !matches!(paused, Some(WallpaperEvent::PausedChanged { ref output, paused: true })
        if output == "SELFTEST-OUT-1")
    {
        return Err(format!("expected PausedChanged event, got {paused:?}"));
    }

    client
        .set_audio(Some(true), Some(65), None)
        .await
        .map_err(|e| format!("IPC SetAudio failed: {e}"))?;
    client
        .set_speed(1.25, None)
        .await
        .map_err(|e| format!("IPC SetSpeed failed: {e}"))?;
    client
        .set_fit_mode(SetFitModeRequest {
            fit_mode: WallpaperFitMode::Contain,
            align_x: Some(0.0),
            align_y: Some(0.0),
            zoom: Some(1.0),
            bg_color: Some("#0b0f14".to_string()),
            blur_backdrop: Some(true),
            finite_playback: Some(true),
            output: None,
        })
        .await
        .map_err(|e| format!("IPC SetFitMode failed: {e}"))?;
    client
        .set_layer(WallpaperLayer::Bottom, None)
        .await
        .map_err(|e| format!("IPC SetLayer failed: {e}"))?;

    let status = client
        .status()
        .await
        .map_err(|e| format!("IPC Status failed: {e}"))?;
    if status.outputs.len() != 1
        || !status.outputs[0].paused
        || status.outputs[0].frame_callbacks_active
        || status.outputs[0].layer != WallpaperLayer::Bottom
        || status.outputs[0].effective_fit_mode != WallpaperFitMode::Contain
    {
        return Err(format!("unexpected IPC Status snapshot: {status:?}"));
    }

    // Verify native EOF subscriber delivery
    harness.emit_video_eof("SELFTEST-OUT-1", "/wallpapers/selftest-4k.mp4");
    let eof_ev = tokio::time::timeout(Duration::from_secs(2), subscriber.next_event())
        .await
        .map_err(|_| "timed out waiting for VideoEof event".to_string())?
        .map_err(|e| format!("subscriber read failed: {e}"))?;
    if eof_ev
        != Some(WallpaperEvent::VideoEof {
            output: "SELFTEST-OUT-1".to_string(),
            path: "/wallpapers/selftest-4k.mp4".to_string(),
        })
    {
        return Err(format!("expected exact VideoEof event, got {eof_ev:?}"));
    }

    client
        .shutdown()
        .await
        .map_err(|e| format!("IPC Shutdown failed: {e}"))?;
    Ok(())
}
