//! Legacy `mpvpaper` JSON IPC transport (`input-ipc-server`) for live scaling, audio/speed
//! property updates, video dimension probing, EOF polling, and startup `ENOENT` retry.
//!
//! - **What this file owns**:
//!   - `format_mpv_ipc_server_opt` (escaping/quoting socket paths while rejecting control bytes)
//!     and `runtime_mpv_socket_path`.
//!   - `mpv_scale_params` mapping `WallpaperFitMode` to `panscan` / `keepaspect` / `video-unscaled`.
//!   - Bounded retry Unix socket connection (`connect_mpv_ipc_stream`), `send_mpv_ipc_command`,
//!     `send_mpv_display_properties`, `send_mpv_audio_and_speed_properties`,
//!     `query_mpv_video_dimensions`, and `query_mpv_ipc_property_bool`.
//! - **Explicitly does NOT own**: `mpvpaper` CLI argument construction or child process lifecycle
//!   (`external_backends.rs`) or `selandia-wallpaperd` NDJSON IPC (`wallpaperd_client.rs`).
//! - **Fault-isolation & safety boundaries**: Bounded 120 ms retry window absorbs transient
//!   startup `ENOENT`/`ConnectionRefused` without blocking the shell daemon; bounded 8-line read
//!   with 90 ms timeout prevents stalled sockets from wedging async tasks.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::state::{WallpaperDisplayPrefs, WallpaperFitMode, resolve_effective_fit_mode};
use super::{clamp_playback_speed, secure_runtime_dir};

pub(crate) fn format_mpv_ipc_server_opt(sock: &Path) -> Option<String> {
    let raw = sock.to_str()?;
    if raw.is_empty() || raw.bytes().any(|b| matches!(b, b'\n' | b'\r' | 0)) {
        return None;
    }
    if raw
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'\\'))
    {
        let escaped = raw.replace('\\', "\\\\").replace('"', "\\\"");
        Some(format!("input-ipc-server=\"{escaped}\""))
    } else {
        Some(format!("input-ipc-server={raw}"))
    }
}

pub(crate) fn runtime_mpv_socket_path() -> PathBuf {
    static SOCK_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SOCK_SEQ.fetch_add(1, Ordering::Relaxed);
    secure_runtime_dir().join(format!(
        "selandia-mpvpaper-{}-{seq}.sock",
        std::process::id()
    ))
}

pub(crate) fn mpv_scale_params(mode: WallpaperFitMode) -> (f64, &'static str, &'static str) {
    match mode {
        WallpaperFitMode::Cover => (1.0, "yes", "no"),
        WallpaperFitMode::Contain | WallpaperFitMode::Auto => (0.0, "yes", "no"),
        WallpaperFitMode::Stretch => (0.0, "no", "no"),
        WallpaperFitMode::Center => (0.0, "yes", "downscale-big"),
    }
}

pub(crate) async fn send_mpv_display_properties(
    sock: &Path,
    display: &WallpaperDisplayPrefs,
    dims: Option<(u32, u32)>,
    output_dims: Option<(u32, u32)>,
    finite_playback: bool,
) -> (bool, WallpaperFitMode) {
    let effective = resolve_effective_fit_mode(display.fit_mode(), dims, output_dims);
    let (panscan, keepaspect, unscaled) = mpv_scale_params(effective);
    let align_x = display.clamped_align_x();
    let align_y = display.clamped_align_y();
    let video_zoom = display.clamped_zoom().log2();
    let bg_hex = display.sanitized_bg_hex();
    let keepaspect_bool = keepaspect == "yes";
    let loop_flag = if finite_playback { "no" } else { "inf" };
    let cmds = [
        r#"{"command":["set_property","background","color"]}"#.to_string(),
        format!(r#"{{"command":["set_property","background-color","{bg_hex}"]}}"#),
        format!(r#"{{"command":["set_property","panscan",{panscan:.3}]}}"#),
        format!(r#"{{"command":["set_property","keepaspect",{keepaspect_bool}]}}"#),
        format!(r#"{{"command":["set_property","video-unscaled","{unscaled}"]}}"#),
        format!(r#"{{"command":["set_property","video-align-x",{align_x:.3}]}}"#),
        format!(r#"{{"command":["set_property","video-align-y",{align_y:.3}]}}"#),
        format!(r#"{{"command":["set_property","video-zoom",{video_zoom:.4}]}}"#),
        format!(r#"{{"command":["set_property","loop-file","{loop_flag}"]}}"#),
        format!(r#"{{"command":["set_property","keep-open",{finite_playback}]}}"#),
    ];
    for cmd in &cmds {
        if !send_mpv_ipc_command(sock, cmd).await.unwrap_or(false) {
            return (false, effective);
        }
    }
    (true, effective)
}

pub(crate) async fn send_mpv_audio_and_speed_properties(
    sock: &Path,
    volume: u8,
    mute: bool,
    speed: f64,
) -> bool {
    let vol = volume.min(100);
    let clamped_speed = clamp_playback_speed(speed);
    for cmd in [
        format!(r#"{{"command":["set_property","volume",{vol}]}}"#),
        format!(r#"{{"command":["set_property","mute",{mute}]}}"#),
        format!(r#"{{"command":["set_property","speed",{clamped_speed:.2}]}}"#),
    ] {
        if !send_mpv_ipc_command(sock, &cmd).await.unwrap_or(false) {
            return false;
        }
    }
    true
}

async fn connect_mpv_ipc_stream(socket_path: &Path) -> Option<UnixStream> {
    let deadline = Instant::now() + Duration::from_millis(120);
    loop {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return None;
        }
        match tokio::time::timeout(remaining, UnixStream::connect(socket_path)).await {
            Ok(Ok(stream)) => return Some(stream),
            Ok(Err(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::WouldBlock
                ) =>
            {
                let nap = remaining.min(Duration::from_millis(12));
                if nap.is_zero() {
                    return None;
                }
                tokio::time::sleep(nap).await;
            }
            _ => return None,
        }
    }
}

pub(crate) async fn send_mpv_ipc_command(
    socket_path: &Path,
    json_line: &str,
) -> std::io::Result<bool> {
    let Some(mut stream) = connect_mpv_ipc_stream(socket_path).await else {
        return Ok(false);
    };
    let mut payload = Vec::with_capacity(json_line.len() + 1);
    payload.extend_from_slice(json_line.as_bytes());
    payload.push(b'\n');
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(true)
}

pub(crate) async fn query_mpv_video_dimensions(socket_path: &Path) -> Option<(u32, u32)> {
    let w = query_mpv_ipc_property_u32(socket_path, "width").await?;
    let h = query_mpv_ipc_property_u32(socket_path, "height").await?;
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

async fn query_mpv_ipc_property_u32(socket_path: &Path, prop: &str) -> Option<u32> {
    let val = query_mpv_ipc_property_value(socket_path, prop).await?;
    let n = val
        .as_u64()
        .or_else(|| val.as_f64().map(|f| f.round() as u64))?;
    u32::try_from(n).ok().filter(|&x| x > 0)
}

pub(crate) async fn query_mpv_ipc_property_bool(
    socket_path: &Path,
    prop: &str,
) -> Option<bool> {
    let val = query_mpv_ipc_property_value(socket_path, prop).await?;
    val.as_bool()
}

async fn query_mpv_ipc_property_value(socket_path: &Path, prop: &str) -> Option<Value> {
    let stream = connect_mpv_ipc_stream(socket_path).await?;
    let (reader, mut writer) = stream.into_split();
    let req = format!(r#"{{"command":["get_property","{prop}"]}}"#);
    let mut payload = req.into_bytes();
    payload.push(b'\n');
    writer.write_all(&payload).await.ok()?;
    writer.flush().await.ok()?;

    let mut lines = BufReader::new(reader).lines();
    for _ in 0..8 {
        let line = tokio::time::timeout(Duration::from_millis(90), lines.next_line())
            .await
            .ok()?
            .ok()??;
        let val: Value = serde_json::from_str(&line).ok()?;
        if val.get("error").and_then(Value::as_str) == Some("success") {
            return val.get("data").cloned();
        }
    }
    None
}
