//! Headless IPC harness (for isolated integration tests) and `niridesk-wallpaperd` daemon tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, watch};

use crate::crossfade::DEFAULT_CROSSFADE_MS;
use crate::fit::{WallpaperFitMode, WallpaperLayer, resolve_effective_fit_mode};
use crate::image_decode::{MediaKind, classify_media_path};
use crate::ipc::{
    DaemonStatus, IncomingIpcCommand, IpcError, IpcRequest, IpcResponse, OutputStatus,
    WallpaperEvent, bind_private_socket, run_ipc_server,
};

/// Headless in-process IPC daemon harness for testing the full NDJSON protocol,
/// state updates, and `VideoEof { output, path }` subscriber broadcast over a real Unix socket.
pub struct HeadlessDaemonHarness {
    socket_path: PathBuf,
    event_tx: broadcast::Sender<WallpaperEvent>,
    shutdown_tx: watch::Sender<bool>,
    server_task: tokio::task::JoinHandle<()>,
    loop_task: tokio::task::JoinHandle<()>,
}

impl HeadlessDaemonHarness {
    /// Start a headless wallpaper daemon on `socket_path` with a virtual 4K @ 1.25x output `"SELFTEST-OUT-1"`.
    pub async fn start(socket_path: PathBuf) -> Result<Self, IpcError> {
        let listener = bind_private_socket(&socket_path).await?;
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<IncomingIpcCommand>(32);
        let (event_tx, _event_rx) = broadcast::channel::<WallpaperEvent>(64);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let srv_path = socket_path.clone();
        let srv_events = event_tx.clone();
        let srv_shutdown = shutdown_rx.clone();
        let server_task = tokio::spawn(async move {
            run_ipc_server(listener, srv_path, cmd_tx, srv_events, srv_shutdown, None).await;
        });

        let loop_path = socket_path.clone();
        let loop_events = event_tx.clone();
        let loop_shutdown_tx = shutdown_tx.clone();
        let loop_task = tokio::spawn(async move {
            let mut output = OutputStatus {
                name: "SELFTEST-OUT-1".to_string(),
                logical_width: 3072,
                logical_height: 1728,
                physical_width: 3840,
                physical_height: 2160,
                scale_120: 150,
                layer: WallpaperLayer::Background,
                active_path: None,
                media_kind: None,
                media_width: None,
                media_height: None,
                requested_fit_mode: WallpaperFitMode::Auto,
                effective_fit_mode: WallpaperFitMode::Contain,
                paused: false,
                muted: false,
                volume: 100,
                speed: 1.0,
                finite_playback: false,
                requested_hwdec: "vaapi".to_string(),
                active_hwdec: Some("vaapi".to_string()),
                crossfade_active: false,
                frame_callbacks_active: false,
            };

            while let Some(cmd) = cmd_rx.recv().await {
                if cmd.reply_tx.is_closed() { continue; }
                let mut should_stop = false;
                let resp = match cmd.request {
                    IpcRequest::Ping => IpcResponse::Pong {
                        pid: std::process::id(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                    },
                    IpcRequest::Status => IpcResponse::Status(DaemonStatus {
                        pid: std::process::id(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                        socket_path: loop_path.display().to_string(),
                        headless: true,
                        default_hwdec: "vaapi".to_string(),
                        default_layer: output.layer,
                        crossfade_ms: DEFAULT_CROSSFADE_MS,
                        outputs: vec![output.clone()],
                    }),
                    IpcRequest::Load(load) => {
                        let kind = classify_media_path(Path::new(&load.path));
                        output.active_path = Some(load.path.clone());
                        output.media_kind = Some(kind);
                        if let Some(fit) = load.fit_mode {
                            output.requested_fit_mode = fit;
                        }
                        if let Some(finite) = load.finite_playback {
                            output.finite_playback = finite;
                        }
                        if let Some(paused) = load.paused {
                            output.paused = paused;
                        }
                        if let Some(muted) = load.muted {
                            output.muted = muted;
                        }
                        if let Some(vol) = load.volume {
                            output.volume = vol.min(100);
                        }
                        if let Some(speed) = load.speed
                            && speed.is_finite()
                        {
                            output.speed = speed.clamp(0.25, 4.0);
                        }
                        if let Some(layer) = load.layer {
                            output.layer = layer;
                        }
                        output.effective_fit_mode = resolve_effective_fit_mode(
                            output.requested_fit_mode,
                            Some((3840, 2160)),
                            Some((output.physical_width, output.physical_height)),
                        );
                        output.frame_callbacks_active = kind == MediaKind::Video && !output.paused;
                        let _ = loop_events.send(WallpaperEvent::MediaLoaded {
                            output: output.name.clone(),
                            path: load.path.clone(),
                            kind,
                            width: 3840,
                            height: 2160,
                        });
                        IpcResponse::Ok {
                            message: format!("loaded '{}' (headless)", load.path),
                        }
                    }
                    IpcRequest::SetPaused { paused, .. } => {
                        output.paused = paused;
                        output.frame_callbacks_active =
                            output.media_kind == Some(MediaKind::Video) && !paused;
                        let _ = loop_events.send(WallpaperEvent::PausedChanged {
                            output: output.name.clone(),
                            paused,
                        });
                        IpcResponse::Ok {
                            message: format!("paused={paused}"),
                        }
                    }
                    IpcRequest::SetAudio { muted, volume, .. } => {
                        if let Some(m) = muted {
                            output.muted = m;
                        }
                        if let Some(v) = volume {
                            output.volume = v.min(100);
                        }
                        IpcResponse::Ok {
                            message: "audio updated".to_string(),
                        }
                    }
                    IpcRequest::SetSpeed { speed, .. } => {
                        output.speed = if speed.is_finite() {
                            speed.clamp(0.25, 4.0)
                        } else {
                            1.0
                        };
                        IpcResponse::Ok {
                            message: format!("speed={:.2}", output.speed),
                        }
                    }
                    IpcRequest::SetFitMode(req) => {
                        output.requested_fit_mode = req.fit_mode;
                        if let Some(finite) = req.finite_playback {
                            output.finite_playback = finite;
                        }
                        output.effective_fit_mode = resolve_effective_fit_mode(
                            req.fit_mode,
                            Some((3840, 2160)),
                            Some((output.physical_width, output.physical_height)),
                        );
                        IpcResponse::Ok {
                            message: format!("fit_mode={}", req.fit_mode.as_str()),
                        }
                    }
                    IpcRequest::SetLayer { layer, .. } => {
                        output.layer = layer;
                        IpcResponse::Ok {
                            message: format!("layer={}", layer.as_str()),
                        }
                    }
                    IpcRequest::Shutdown => {
                        should_stop = true;
                        let _ = loop_events.send(WallpaperEvent::ShuttingDown);
                        let _ = loop_shutdown_tx.send(true);
                        IpcResponse::Ok {
                            message: "shutting down".to_string(),
                        }
                    }
                    IpcRequest::Subscribe => IpcResponse::Subscribed,
                };
                let _ = cmd.reply_tx.send(resp);
                if should_stop {
                    break;
                }
            }
        });

        Ok(Self {
            socket_path,
            event_tx,
            shutdown_tx,
            server_task,
            loop_task,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Broadcast a `VideoEof { output, path }` event (mirroring `MPV_EVENT_END_FILE` with
    /// `MPV_END_FILE_REASON_EOF`) to all active `Subscribe` connections.
    pub fn emit_video_eof(&self, output: impl Into<String>, path: impl Into<String>) {
        let _ = self.event_tx.send(WallpaperEvent::VideoEof {
            output: output.into(),
            path: path.into(),
        });
    }

    /// Cleanly stop the headless IPC server and remove its temporary socket file.
    pub async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), self.server_task).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), self.loop_task).await;
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use crate::ipc::{LoadRequest, SetFitModeRequest, WallpaperdClient};

    #[tokio::test]
    async fn headless_ipc_roundtrip_and_video_eof_subscriber_delivery() {
        let sock = std::env::temp_dir().join(format!(
            "niridesk-wallpaperd-test-{}-{}.sock",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let harness = HeadlessDaemonHarness::start(sock.clone()).await.unwrap();
        let client = WallpaperdClient::new(&sock);

        let (pid, ver) = client.ping().await.unwrap();
        assert_eq!(pid, std::process::id());
        assert!(!ver.is_empty());

        let mut sub = client.subscribe().await.unwrap();

        let mut load = LoadRequest::new("/wallpapers/miku-4k.mp4");
        load.fit_mode = Some(WallpaperFitMode::Auto);
        load.finite_playback = Some(true);
        client.load(load).await.unwrap();

        let loaded_ev = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            loaded_ev,
            WallpaperEvent::MediaLoaded {
                kind: MediaKind::Video,
                ..
            }
        ));

        // Verify pause stops frame callbacks cleanly
        client.set_paused(true, None).await.unwrap();
        let paused_ev = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            paused_ev,
            WallpaperEvent::PausedChanged {
                output: "SELFTEST-OUT-1".to_string(),
                paused: true
            }
        );

        let st = client.status().await.unwrap();
        assert_eq!(st.outputs.len(), 1);
        assert!(st.outputs[0].paused);
        assert!(!st.outputs[0].frame_callbacks_active);
        assert_eq!(st.outputs[0].effective_fit_mode, WallpaperFitMode::Cover);

        // Verify audio, speed, fit mode, and layer live updates
        client.set_audio(Some(true), Some(42), None).await.unwrap();
        client.set_speed(1.5, None).await.unwrap();
        client
            .set_fit_mode(SetFitModeRequest {
                fit_mode: WallpaperFitMode::Contain,
                align_x: None,
                align_y: None,
                zoom: None,
                bg_color: None,
                blur_backdrop: None,
                finite_playback: Some(true),
                output: None,
            })
            .await
            .unwrap();
        client.set_layer(WallpaperLayer::Bottom, None).await.unwrap();

        let st2 = client.status().await.unwrap();
        assert!(st2.outputs[0].muted);
        assert_eq!(st2.outputs[0].volume, 42);
        assert!((st2.outputs[0].speed - 1.5).abs() < 1e-6);
        assert_eq!(st2.outputs[0].effective_fit_mode, WallpaperFitMode::Contain);
        assert_eq!(st2.outputs[0].layer, WallpaperLayer::Bottom);

        // Verify exact `VideoEof { output, path }` delivery over Unix socket
        harness.emit_video_eof("SELFTEST-OUT-1", "/wallpapers/miku-4k.mp4");
        let eof_ev = tokio::time::timeout(Duration::from_secs(2), sub.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            eof_ev,
            WallpaperEvent::VideoEof {
                output: "SELFTEST-OUT-1".to_string(),
                path: "/wallpapers/miku-4k.mp4".to_string(),
            }
        );

        client.shutdown().await.unwrap();
        harness.stop().await;
    }
}
