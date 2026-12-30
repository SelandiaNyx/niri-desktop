//! End-to-end isolated unit tests for `niridesk-stage` NDJSON IPC client & controller wiring.
//!
//! Spawns a local mock Unix-domain NDJSON `Stage` server inside a private temp directory so zero
//! host GPU/Wayland/EGL resources or host `niridesk-stage` daemons are ever touched.

mod default_handoff;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use niridesk_ipc::stage::{
    StageEvent, StageRailAction, StageRailState, StageRequest, StageResponse, StageRole,
    StageWallpaperFitMode, encode_rgba_base64,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::broadcast;

use super::super::controller::{WallpaperBackendController, WallpaperRenderAction};
use super::super::scanner::WallpaperKind;
use super::super::stage_client::{is_stage_supported_image, to_stage_display_prefs};
use super::super::state::{WallpaperDisplayPrefs, WallpaperStateFile};
use super::{TempTestDir, make_test_item};

struct MockStageServer {
    backdrop: Arc<Mutex<default_handoff::Backdrop>>,
    recorded: Arc<Mutex<Vec<StageRequest>>>,
    events_tx: broadcast::Sender<StageEvent>,
    task: tokio::task::JoinHandle<()>,
}

impl MockStageServer {
    async fn start(sock_path: &Path, emit_color_on_load: bool) -> Self {
        Self::start_with_role(sock_path, StageRole::Wallpaper, emit_color_on_load).await
    }

    async fn start_with_role(
        sock_path: &Path,
        role: StageRole,
        emit_color_on_load: bool,
    ) -> Self {
        let listener = UnixListener::bind(sock_path).expect("bind mock stage socket");
        let recorded = Arc::new(Mutex::new(Vec::<StageRequest>::new()));
        let (events_tx, _) = broadcast::channel::<StageEvent>(16);

        let backdrop = Arc::new(Mutex::new(default_handoff::Backdrop::default()));
        let srv_backdrop = backdrop.clone();
        let rec_srv = Arc::clone(&recorded);
        let tx_srv = events_tx.clone();
        let sock_owned = sock_path.to_path_buf();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let backdrop = srv_backdrop.clone();
                let rec = Arc::clone(&rec_srv);
                let tx = tx_srv.clone();
                let mut rx = tx_srv.subscribe();
                let sock_del = sock_owned.clone();
                tokio::spawn(async move {
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    let mut subscribed = false;
                    let mut ping_seen = false;
                    loop {
                        tokio::select! {
                            ev = rx.recv(), if subscribed => {
                                if let Ok(ev) = ev {
                                    let line = serde_json::to_string(&ev).unwrap() + "\n";
                                    if w.write_all(line.as_bytes()).await.is_err() {
                                        break;
                                    }
                                    let _ = w.flush().await;
                                }
                            }
                            line_res = lines.next_line() => {
                                let Ok(Some(raw)) = line_res else {
                                    break;
                                };
                                let req: StageRequest = serde_json::from_str(raw.trim()).unwrap();
                                rec.lock().unwrap().push(req.clone());
                                let (wallpaper_visible, active_wallpaper) =
                                    backdrop.lock().unwrap().update(&req, &mut ping_seen);
                                let resp = match req {
                                    StageRequest::InspectRailPlacement => {
                                        let calls = rec.lock().unwrap();
                                        let latest = calls.iter().rev().find_map(|call| match call {
                                            StageRequest::SetOutputPolicy { policy, primary_output, focused_output } =>
                                                Some((*policy, primary_output.clone(), focused_output.clone())),
                                            _ => None,
                                        });
                                        let (policy, primary_output, focused_output) = latest.unwrap_or_default();
                                        StageResponse::RailPlacement {
                                            pid: std::process::id(),
                                            policy, primary_output, focused_output,
                                            presentation: niridesk_ipc::stage::StageRailPresentation::Submitted,
                                        }
                                    }
                                    StageRequest::Ping => StageResponse::Pong {
                                        pid: std::process::id(),
                                        role,
                                        bound_render_node: None,
                                        main_device_matches: true,
                                        swap_interval: 0,
                                        active_wallpaper,
                                        window_adjacent: false,
                                        adaptive_fade: 1.0,
                                        wallpaper_visible,
                                        rail_visible: role == StageRole::Full,
                                        rail_style: "floating_islands".to_string(),
                                        dock_edge: "left".to_string(),
                                        output_scale_120: 150,
                                        osd_visible: false,
                                        tooltip_visible: false,
                                        output_policy: niridesk_ipc::stage::StageRailOutputPolicy::Primary,
                                        outputs: Vec::new(),
                                    },
                                    StageRequest::Subscribe => {
                                        subscribed = true;
                                        StageResponse::Subscribed
                                    }
                                    StageRequest::LoadWallpaper { path, .. } => {
                                        if emit_color_on_load {
                                            let _ = tx.send(StageEvent::ColorFieldUpdated {
                                                path,
                                                seeds_hex: vec!["#39c5bb".to_string()],
                                                edge_luma_p95_permille: [110, 220, 330, 440],
                                                mean_luma_permille: 250,
                                                scene_cut: true,
                                            });
                                        }
                                        StageResponse::Ok {
                                            message: Some("loaded".to_string()),
                                        }
                                    }
                                    StageRequest::ClearWallpaper
                                    | StageRequest::RetireDefaultWallpaper
                                    | StageRequest::RetireWallpaperImage{..}
                                    | StageRequest::SetDisplayPrefs { .. }
                                    | StageRequest::SetTheme { .. }
                                    | StageRequest::SetWindowAdjacent { .. }
                                    | StageRequest::SetRailEdge { .. }
                                    | StageRequest::SyncRailState { .. }
                                    | StageRequest::UploadTrayIcon { .. }
                                    | StageRequest::ShowOsd { .. }
                                    | StageRequest::HideOsd
                                    | StageRequest::ShowTooltip { .. }
                                    | StageRequest::HideTooltip
                                    | StageRequest::SetOutputPolicy { .. } => {
                                        StageResponse::Ok { message: None }
                                    }
                                    StageRequest::Shutdown => {
                                        let line = serde_json::to_string(&StageResponse::Ok {
                                            message: Some("shutting down".to_string()),
                                        })
                                        .unwrap()
                                            + "\n";
                                        let _ = w.write_all(line.as_bytes()).await;
                                        let _ = w.flush().await;
                                        let _ = fs::remove_file(&sock_del);
                                        break;
                                    }
                                };
                                let line = serde_json::to_string(&resp).unwrap() + "\n";
                                if w.write_all(line.as_bytes()).await.is_err() {
                                    break;
                                }
                                let _ = w.flush().await;
                            }
                        }
                    }
                });
            }
        });

        Self {
            backdrop,
            recorded,
            events_tx,
            task,
        }
    }

    fn requests(&self) -> Vec<StageRequest> {
        self.recorded.lock().unwrap().clone()
    }

    fn stop(self) {
        self.task.abort();
        drop(self.events_tx);
    }
}

#[test]
fn stage_image_format_and_display_pref_helpers_work() {
    assert!(is_stage_supported_image(Path::new("/a/b.png")));
    assert!(is_stage_supported_image(Path::new("/a/b.JPG")));
    assert!(is_stage_supported_image(Path::new("/a/b.jpeg")));
    assert!(is_stage_supported_image(Path::new("/a/b.WebP")));

    assert!(!is_stage_supported_image(Path::new("/a/b.svg")));
    assert!(!is_stage_supported_image(Path::new("/a/b.gif")));
    assert!(!is_stage_supported_image(Path::new("/a/b.avif")));
    assert!(!is_stage_supported_image(Path::new("/a/b.jxl")));
    assert!(!is_stage_supported_image(Path::new("/a/b.bmp")));
    assert!(!is_stage_supported_image(Path::new("/a/b.mp4")));
    assert!(!is_stage_supported_image(Path::new("/a/noext")));

    let prefs = WallpaperDisplayPrefs {
        mode: "contain".to_string(),
        align_x: -1.0,
        align_y: 1.0,
        zoom: 1.5,
        blur_backdrop: false,
        bg_color: "#112233".to_string(),
        transition: "fade".to_string(),
        duration: 0.6,
    };
    let stage_prefs = to_stage_display_prefs(&prefs);
    assert_eq!(stage_prefs.fit_mode, StageWallpaperFitMode::Contain);
    assert!((stage_prefs.align_x - 0.0).abs() < 1e-6);
    assert!((stage_prefs.align_y - 1.0).abs() < 1e-6);
    assert!((stage_prefs.zoom - 1.5).abs() < 1e-6);
    assert_eq!(stage_prefs.bg_color, "#112233");
    assert!(!stage_prefs.blur_backdrop);

    let center = to_stage_display_prefs(&WallpaperDisplayPrefs::default());
    assert!((center.align_x - 0.5).abs() < 1e-6);
    assert!((center.align_y - 0.5).abs() < 1e-6);
}

#[test]
fn stage_load_color_field_prefs_adjacent_theme_svg_fallback_and_shutdown() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = TempTestDir::new("niridesk-stage-e2e");
    let sock = dir.path().join("niridesk-stage.sock");
    let state_path = dir.path().join("wallpaper.json");
    let png = dir.path().join("hero.png");
    let jpg = dir.path().join("alt.jpg");
    let svg = dir.path().join("vector.svg");
    fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(&jpg, b"\xff\xd8\xff\xe0").unwrap();
    fs::write(&svg, b"<svg/>").unwrap();

    let png_item = make_test_item("hero", WallpaperKind::Image, &png, Some(png.clone()));
    let jpg_item = make_test_item("alt", WallpaperKind::Image, &jpg, Some(jpg.clone()));
    let svg_item = make_test_item("vec", WallpaperKind::Image, &svg, Some(svg.clone()));

    rt.block_on(async {
        let srv = MockStageServer::start(&sock, true).await;

        let mut ctrl = WallpaperBackendController::new(&state_path, WallpaperStateFile::default());
        ctrl.set_stage_socket_path(&sock);
        ctrl.set_wallpaperd_socket_path(dir.path().join("inactive.sock"));
        ctrl.set_stage_binary_override(Some(None));
        let color_notify = ctrl.stage_color_field_notifier();

        // Cache adjacency before `stage` starts so it syncs immediately upon Load.
        ctrl.set_stage_window_adjacent(true).await;

        let act = ctrl
            .apply_wallpaper_for_output(&png_item, Some("OUT-1"), Some((1920, 1080)), None)
            .await
            .expect("apply png via mock stage");
        assert_eq!(
            act,
            WallpaperRenderAction::NativeStage {
                pid: std::process::id(),
                image_path: png.clone(),
            }
        );
        assert!(ctrl.is_using_stage());
        assert!(ctrl.has_external_renderer());
        assert!(!ctrl.is_playing_video_renderer());

        tokio::time::timeout(Duration::from_secs(2), color_notify.notified())
            .await
            .expect("ColorFieldUpdated must notify subscriber");
        let ev = ctrl
            .take_latest_stage_color_field()
            .expect("latest ColorFieldUpdated payload");
        assert_eq!(
            ev,
            StageEvent::ColorFieldUpdated {
                path: png.to_string_lossy().into_owned(),
                seeds_hex: vec!["#39c5bb".to_string()],
                edge_luma_p95_permille: [110, 220, 330, 440],
                mean_luma_permille: 250,
                scene_cut: true,
            }
        );

        // Verify `Subscribe` preceded `LoadWallpaper` and cached `SetWindowAdjacent(true)` arrived.
        let reqs = srv.requests();
        let sub_idx = reqs
            .iter()
            .position(|r| matches!(r, StageRequest::Subscribe))
            .expect("Subscribe must be sent");
        let load_idx = reqs
            .iter()
            .position(|r| matches!(r, StageRequest::LoadWallpaper { .. }))
            .expect("LoadWallpaper must be sent");
        assert!(
            sub_idx < load_idx,
            "Subscribe must precede LoadWallpaper to prevent missed ColorFieldUpdated events"
        );
        assert!(
            reqs.iter()
                .any(|r| matches!(r, StageRequest::SetWindowAdjacent { adjacent: true }))
        );

        // `apply_display_live` forwards `SetDisplayPrefs` while stage is active.
        ctrl.state_mut().display.mode = "stretch".to_string();
        assert!(ctrl.apply_display_live(Some((1920, 1080))).await);
        assert!(srv.requests().iter().any(|r| matches!(
            r,
            StageRequest::SetDisplayPrefs { display }
                if display.fit_mode == StageWallpaperFitMode::Stretch
        )));

        // `set_stage_theme` forwards `SetTheme`.
        let theme_req = StageRequest::SetTheme {
            preset_id: "miku_blueprint".to_string(),
            dark: true,
            eye_care: Some("comfort".to_string()),
            corner_profile: Some("soft_tactile".to_string()),
            reduced_motion: false,
            opacity_override: None,
            optical_frost_ring: true,
            dynamic_seed_hex: None,
            dynamic_variant: None,
            hue_nudge_deg: 0.0,
            chroma_scale: 1.0,
        };
        ctrl.set_stage_theme(&theme_req).await;
        assert!(srv.requests().contains(&theme_req));

        // JPG also routes to `NativeStage`.
        let jpg_act = ctrl
            .apply_wallpaper_for_output(&jpg_item, Some("OUT-1"), Some((1920, 1080)), None)
            .await
            .unwrap();
        assert!(matches!(jpg_act, WallpaperRenderAction::NativeStage { .. }));

        // A manually attached wallpaper-only server cannot be shut down
        // to make room for GTK. Keep displaying its last accepted image.
        let old = ctrl.state().clone();
        assert!(matches!(
            ctrl.apply_wallpaper_for_output(&svg_item, Some("OUT-1"), Some((1920, 1080)), None)
                .await,
            Err(super::super::WallpaperError::RendererBusy)
        ));
        assert_eq!(ctrl.state(), &old);
        assert!(ctrl.is_using_stage());
        ctrl.shutdown_on_exit().await;
        assert!(!srv.requests().contains(&StageRequest::Shutdown));
        srv.stop();

        // A second manually attached server has independent ownership.
        let owned_sock = dir.path().join("owned-stage.sock");
        let owned_srv = MockStageServer::start(&owned_sock, false).await;
        ctrl.set_stage_socket_path(&owned_sock);
        let _ = ctrl
            .apply_wallpaper_for_output(&png_item, Some("OUT-1"), Some((1920, 1080)), None)
            .await
            .unwrap();
        ctrl.shutdown_on_exit().await;
        assert!(!ctrl.is_using_stage());
        assert!(!ctrl.stage_spawned_by_self());
        assert!(owned_sock.exists());
        assert!(!owned_srv.requests().contains(&StageRequest::Shutdown));
        owned_srv.stop();

        // When binary override is `None` and socket does not exist, falls back cleanly to GTK4.
        let missing_sock = dir.path().join("missing-stage.sock");
        ctrl.set_stage_socket_path(&missing_sock);
        let fallback_act = ctrl
            .apply_wallpaper_for_output(&png_item, Some("OUT-1"), Some((1920, 1080)), None)
            .await
            .unwrap();
        assert_eq!(
            fallback_act,
            WallpaperRenderAction::NativeGtkCrossfade { image_path: png }
        );
    });
}

#[test]
fn stage_full_role_keeps_rail_alive_across_clear_wallpaper_and_routes_rail_events() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = TempTestDir::new("niridesk-stage-full-e2e");
    let sock = dir.path().join("niridesk-stage-full.sock");
    let state_path = dir.path().join("wallpaper.json");
    let png = dir.path().join("hero.png");
    let svg = dir.path().join("vector.svg");
    fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(&svg, b"<svg/>").unwrap();

    let png_item = make_test_item("hero", WallpaperKind::Image, &png, Some(png.clone()));
    let svg_item = make_test_item("vec", WallpaperKind::Image, &svg, Some(svg.clone()));

    rt.block_on(async {
        let srv = MockStageServer::start_with_role(&sock, StageRole::Full, false).await;
        let mut ctrl = WallpaperBackendController::new(&state_path, WallpaperStateFile::default());
        ctrl.set_stage_socket_path(&sock);
        ctrl.set_wallpaperd_socket_path(dir.path().join("inactive.sock"));
        ctrl.set_stage_binary_override(Some(None));
        ctrl.set_stage_desired_role(StageRole::Full);
        let rail_notify = ctrl.stage_rail_event_notifier();

        let pid = ctrl
            .ensure_stage_rail_started("left")
            .await
            .expect("start full-role stage rail");
        assert_eq!(pid, std::process::id());
        assert!(ctrl.is_stage_rail_active());

        // Sync metadata-only rail state & upload a 2x2 HiDPI tray icon.
        let state = StageRailState {
            rail_visible: true,
            clock_primary: "14:30".to_string(),
            clock_secondary: Some("周六".to_string()),
            ..StageRailState::default()
        };
        ctrl.sync_stage_rail_state(&state).await.unwrap();
        let b64 = encode_rgba_base64(&[255; 16]);
        ctrl.upload_stage_tray_icon(42, 2, 2, b64)
            .await
            .unwrap();

        // Forward optical Micro-OSD, Tooltip, and OutputPolicy requests over NDJSON.
        ctrl.send_stage_request(&StageRequest::ShowOsd {
            state: Box::new(niridesk_ipc::stage::StageOsdState {
                title: "PipeWire".to_string(),
                value_label: Some("72%".to_string()),
                progress: Some(0.72),
                ..niridesk_ipc::stage::StageOsdState::default()
            }),
        })
        .await
        .unwrap();
        ctrl.send_stage_request(&StageRequest::HideOsd).await.unwrap();
        ctrl.send_stage_request(&StageRequest::ShowTooltip {
            state: Box::new(niridesk_ipc::stage::StageTooltipState {
                primary: "Fcitx5".to_string(),
                ..niridesk_ipc::stage::StageTooltipState::default()
            }),
        })
        .await
        .unwrap();
        ctrl.send_stage_request(&StageRequest::HideTooltip)
            .await
            .unwrap();
        ctrl.send_stage_request(&StageRequest::SetOutputPolicy {
            policy: niridesk_ipc::stage::StageRailOutputPolicy::Primary,
            primary_output: Some("OUT-1".to_string()),
            focused_output: Some("OUT-1".to_string()),
        })
        .await
        .unwrap();

        // A read must detect the old policy without mutating it. Confirm a
        // distinct policy only over the same authenticated peer.
        use niridesk_ipc::protocol::RailPlacementStatus;
        let probe = ctrl.rail_placement_probe(&crate::RailPlacement::All, None).unwrap();
        assert_eq!(probe.inspect(false).await, RailPlacementStatus::NotLoaded);
        assert!(probe.submit().await);
        assert_eq!(probe.inspect(true).await, RailPlacementStatus::Applied);

        // Broadcast RailAction + NeedTrayIcon from mock Stage -> verify wakeup and drain.
        let _ = srv.events_tx.send(StageEvent::RailAction {
            action: StageRailAction::OpenLauncher,
        });
        let _ = srv.events_tx.send(StageEvent::NeedTrayIcon {
            item_id: "fcitx5".to_string(),
            icon_hash: 42,
            target_px: 36,
        });
        tokio::time::timeout(Duration::from_secs(2), rail_notify.notified())
            .await
            .expect("rail events must notify subscriber");
        let mut events = Vec::new();
        for _ in 0..20 {
            events.extend(ctrl.drain_stage_rail_events());
            if events.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(events.contains(&StageEvent::RailAction {
            action: StageRailAction::OpenLauncher,
        }));
        assert!(events.contains(&StageEvent::NeedTrayIcon {
            item_id: "fcitx5".to_string(),
            icon_hash: 42,
            target_px: 36,
        }));

        // Load static PNG on Stage, then switch to unsupported SVG: must retire the matching image
        // (NOT Shutdown) so `is_stage_rail_active()` remains true without flicker!
        let _ = ctrl
            .apply_wallpaper_for_output(&png_item, Some("OUT-1"), Some((1920, 1080)), None)
            .await
            .unwrap();
        assert!(ctrl.is_using_stage());
        let svg_act = ctrl
            .apply_wallpaper_for_output(&svg_item, Some("OUT-1"), Some((1920, 1080)), None)
            .await
            .unwrap();
        assert_eq!(
            svg_act,
            WallpaperRenderAction::NativeGtkCrossfade { image_path: svg }
        );
        assert!(!ctrl.is_using_stage());
        assert!(
            ctrl.is_stage_rail_active(),
            "StageRole::Full rail must stay alive across image transitions"
        );
        assert!(
            srv.requests()
                .iter()
                .any(|r| matches!(r, StageRequest::RetireWallpaperImage{path} if Path::new(path)==png))
        );
        assert!(
            !srv.requests()
                .iter()
                .any(|r| matches!(r, StageRequest::Shutdown)),
            "retiring a static image must keep the rail running"
        );

        // Even with wallpaper cleared, `set_stage_window_adjacent` & `set_stage_theme` still forward!
        ctrl.set_stage_window_adjacent(true).await;
        assert!(
            srv.requests()
                .iter()
                .any(|r| matches!(r, StageRequest::SetWindowAdjacent { adjacent: true }))
        );

        // Generic rail requests never acquire lifecycle authority.
        assert!(
            ctrl.send_stage_request(&StageRequest::Shutdown)
                .await
                .is_err()
        );
        ctrl.shutdown_on_exit().await;
        assert!(!ctrl.is_stage_rail_active());
        assert!(!srv.requests().contains(&StageRequest::Shutdown));
        srv.stop();
    });
}
