//! Shared binary (`bincode`) & JSON (`serde_json`) Unix domain socket RPC and event protocol
//! for the NiriDesk native Wayland desktop suite.

pub mod framing;
pub mod protocol;
pub mod stage;
pub mod transport;

pub use framing::{
    FRAME_HEADER_LEN, FRAME_MAGIC, IpcError, MAX_FRAME_BYTES, WireCodec, decode_frame_from_slice,
    decode_payload, encode_frame_to_vec, encode_payload, read_frame, write_frame,
};
pub use protocol::{
    DEFAULT_SOCKET_NAME, DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode,
    MediaCommand, MonkeyAction, MonkeyProbeReport, OsdPayload, PROTOCOL_VERSION, PerfMode,
    RailStyle, RpcRequestEnvelope, RpcResponseEnvelope, ShellStateSnapshot, ShellSurface,
    StudioTab, SurfaceAction, UiLocale, default_socket_path, is_valid_studio_card_id,
};
pub use stage::{
    DEFAULT_STAGE_BG_COLOR, DEFAULT_STAGE_OSD_TIMEOUT_MS, DEFAULT_STAGE_SOCKET_FILENAME,
    MAX_STAGE_IPC_LINE_BYTES, MAX_STAGE_OSD_TIMEOUT_MS, MIN_STAGE_OSD_TIMEOUT_MS,
    StageDisplayPrefs, StageEvent, StageOsdState, StageOsdTone, StageOutputInfo,
    StageRailOutputPolicy, StageRequest, StageResponse, StageRole, StageTooltipState,
    StageWallpaperFitMode, default_stage_socket_path, resolve_default_stage_socket_path,
};
pub use transport::{
    IpcClient, IpcEventStream, IpcServerHandle, bind_unix_listener, spawn_ipc_server,
    spawn_ipc_server_with_shutdown,
};

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::sync::{Mutex, broadcast};

    use super::*;

    fn sample_requests() -> Vec<DaemonRequest> {
        let mut reqs = vec![
            DaemonRequest::Ping,
            DaemonRequest::Launcher,
            DaemonRequest::Clipboard,
            DaemonRequest::ClipboardClear,
            DaemonRequest::QuickDeck,
            DaemonRequest::AiDrawer,
            DaemonRequest::Studio(None),
            DaemonRequest::Studio(Some(StudioTab::VisualThemes)),
            DaemonRequest::Notifications,
            DaemonRequest::NotificationsClear,
            DaemonRequest::DoNotDisturbToggle,
            DaemonRequest::PowerMenu,
            DaemonRequest::Osd(OsdPayload::Volume {
                percent: 84,
                muted: false,
                device_label: Some("Built-in Audio Analog Stereo".to_string()),
            }),
            DaemonRequest::Osd(OsdPayload::Brightness {
                percent: 72,
                output_name: Some("DP-6".to_string()),
            }),
            DaemonRequest::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Toggle,
            },
            DaemonRequest::Surface {
                surface: ShellSurface::Studio(Some(StudioTab::DisplayInput)),
                action: SurfaceAction::Open,
            },
            DaemonRequest::Surface {
                surface: ShellSurface::Osd(OsdPayload::PerformanceMode {
                    mode: PerfMode::Gaming,
                    auto_enabled: true,
                }),
                action: SurfaceAction::Open,
            },
            DaemonRequest::BarToggle,
            DaemonRequest::SetDockEdge {
                edge: DockEdge::Top,
            },
            DaemonRequest::SetRailStyle {
                style: RailStyle::FloatingIslands,
                show_telemetry: Some(true),
            },
            DaemonRequest::SetLocale {
                locale: UiLocale::EnUs,
            },
            DaemonRequest::ScreenRecordToggle,
            DaemonRequest::OcrCapture,
            DaemonRequest::WallpaperCycle,
            DaemonRequest::WallpaperSet {
                path: "/usr/share/backgrounds/niridesk.webp".to_string(),
            },
            DaemonRequest::WallpaperReloadDisplay,
            DaemonRequest::PerfCycle,
            DaemonRequest::PerfSet {
                mode: PerfMode::Performance,
                auto_enabled: None,
            },
            DaemonRequest::PerfToggleAuto,
            DaemonRequest::PerfSetAuto { enabled: false },
            DaemonRequest::IdleToggle,
            DaemonRequest::ReloadTheme {
                preset: Some("miku_blueprint".to_string()),
                dark: Some(true),
                eye_care: Some("comfort".to_string()),
                corner_profile: Some("architectural_crisp".to_string()),
                rail_edge: Some(DockEdge::Right),
                locale: Some(UiLocale::ZhCn),
                opacity_override: Some(0.92),
                font_scale: Some(1.10),
                reduced_motion: Some(false),
                clear_opacity_override: false,
                dynamic_palette: None,
                wallpaper_seed: None,
                dynamic_variant: None,
                optical_frost_ring: None,
                hue_nudge_deg: Some(12.5),
                chroma_scale: Some(1.15),
            },
            DaemonRequest::reload_theme_simple(Some("niridesk_architectural".to_string()), Some(false)),
            DaemonRequest::VolumeStep { delta: 5 },
            DaemonRequest::VolumeSet { percent: 75 },
            DaemonRequest::VolumeMuteToggle,
            DaemonRequest::MicMuteToggle,
            DaemonRequest::SetAudioOveramp { enabled: true },
            DaemonRequest::BrightnessStep { delta: -5 },
            DaemonRequest::BrightnessSet { percent: 60 },
            DaemonRequest::SetNightLight {
                enabled: true,
                kelvin: Some(4200),
            },
            DaemonRequest::ReloadNotificationRules,
            DaemonRequest::ReloadPowerTimers,
            DaemonRequest::ReloadPerformancePolicy,
            DaemonRequest::ReloadRailLayout,
            DaemonRequest::RecordColorSwatch {
                r: 0x1A,
                g: 0xBC,
                b: 0x9C,
            },
            DaemonRequest::MediaControl {
                command: MediaCommand::PlayPause,
            },
            DaemonRequest::LockSession,
            DaemonRequest::GetStateSnapshot,
            DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree),
            DaemonRequest::MonkeyProbe(MonkeyAction::RapidSurfaceToggle {
                surface: ShellSurface::QuickDeck,
                iterations: 500,
            }),
            DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                mime_type: "image/png".to_string(),
                payload: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            }),
            DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics),
            DaemonRequest::SetClockTimezone {
                sync_with_system: true,
                timezone: None,
            },
            DaemonRequest::SetClockTimezone {
                sync_with_system: false,
                timezone: Some("Asia/Shanghai".to_string()),
            },
            DaemonRequest::OpenStudioCard {
                tab: StudioTab::PerformanceGaming,
                card_id: "perf-scx-silicon".to_string(),
            },
            DaemonRequest::LauncherWindows,
            DaemonRequest::LauncherCommands,
            DaemonRequest::ThemeToggle,
            DaemonRequest::NightLightToggle,
            DaemonRequest::DesktopMode {
                action: "focus".to_string(),
            },
        ];

        for tab in StudioTab::ALL {
            reqs.push(DaemonRequest::Studio(Some(tab)));
        }

        reqs
    }

    #[test]
    fn studio_tab_home_plus_10_domains_and_legacy_slugs_resolve_cleanly() {
        assert_eq!(StudioTab::ALL.len(), 11);
        assert_eq!(StudioTab::ALL[0], StudioTab::Home);
        assert_eq!(StudioTab::default(), StudioTab::Home);
        assert_eq!(ShellSurface::AiDrawer.namespace(), "niridesk-ai");

        // Canonical roundtrip for Home + all 10 domains.
        for (idx, tab) in StudioTab::ALL.into_iter().enumerate() {
            assert_eq!(tab.index(), idx);
            assert_eq!(StudioTab::from_slug(tab.as_slug()), Some(tab));
            assert!(!tab.label(UiLocale::ZhCn).is_empty());
            assert!(!tab.label(UiLocale::EnUs).is_empty());
            assert!(
                tab.label(UiLocale::EnUs).is_ascii(),
                "EnUs label for {tab:?} must be pure ASCII"
            );
            assert!(
                tab.label(UiLocale::ZhCn).chars().all(|c| !c.is_ascii_alphabetic()),
                "ZhCn label for {tab:?} must be pure Chinese without mixed English"
            );
        }

        // Backward-compatible legacy page aliases across all 25+ legacy names.
        let expected_aliases = [
            ("home", StudioTab::Home),
            ("overview", StudioTab::Home),
            ("dashboard", StudioTab::Home),
            ("start", StudioTab::Home),
            ("visual-themes", StudioTab::Appearance),
            ("appearance", StudioTab::Appearance),
            ("wallpapers", StudioTab::Wallpapers),
            ("display-layout", StudioTab::DisplayInput),
            ("displays", StudioTab::DisplayInput),
            ("input", StudioTab::DisplayInput),
            ("desktop", StudioTab::DisplayInput),
            ("applications", StudioTab::DisplayInput),
            ("audio-streams", StudioTab::AudioCapture),
            ("sound", StudioTab::AudioCapture),
            ("capture", StudioTab::AudioCapture),
            ("network-bluetooth", StudioTab::NetworkRemote),
            ("network", StudioTab::NetworkRemote),
            ("bluetooth", StudioTab::NetworkRemote),
            ("remote", StudioTab::NetworkRemote),
            ("performance-hardware", StudioTab::PerformanceGaming),
            ("performance", StudioTab::PerformanceGaming),
            ("gaming", StudioTab::PerformanceGaming),
            ("monitor", StudioTab::PerformanceGaming),
            ("power", StudioTab::PerformanceGaming),
            ("storage", StudioTab::StorageServices),
            ("services", StudioTab::StorageServices),
            ("logs", StudioTab::StorageServices),
            ("packages", StudioTab::PackagesSecurity),
            ("virtualization", StudioTab::PackagesSecurity),
            ("security", StudioTab::PackagesSecurity),
            ("notifications", StudioTab::NotificationsKeybinds),
            ("shortcuts", StudioTab::NotificationsKeybinds),
            ("startup", StudioTab::NotificationsKeybinds),
            ("keybinds-config", StudioTab::ConfigsAudit),
            ("configs", StudioTab::ConfigsAudit),
            ("backup", StudioTab::ConfigsAudit),
            ("system", StudioTab::ConfigsAudit),
        ];

        for (slug, expected) in expected_aliases {
            assert_eq!(
                StudioTab::from_slug(slug),
                Some(expected),
                "legacy slug '{slug}' must map to {expected:?}"
            );
        }

        // Serde wire names stay by-name (never ordinal) so inserting `Home` breaks no peer.
        for (json, expected) in [
            ("\"home\"", StudioTab::Home),
            ("\"overview\"", StudioTab::Home),
            ("\"appearance\"", StudioTab::Appearance),
            ("\"visual_themes\"", StudioTab::Appearance),
            ("\"configs_audit\"", StudioTab::ConfigsAudit),
            ("\"keybinds-config\"", StudioTab::ConfigsAudit),
        ] {
            assert_eq!(
                serde_json::from_str::<StudioTab>(json).unwrap(),
                expected,
                "serde tab name {json} must map to {expected:?}"
            );
        }
        assert_eq!(
            serde_json::to_string(&StudioTab::Home).unwrap(),
            "\"home\""
        );
    }

    #[test]
    fn ui_locale_and_legacy_json_reload_theme_compat() {
        assert_eq!(UiLocale::default(), UiLocale::ZhCn);
        assert_eq!(UiLocale::ZhCn.as_code(), "zh_CN");
        assert_eq!(UiLocale::EnUs.as_code(), "en_US");
        assert_eq!(UiLocale::from_code("zh_CN"), UiLocale::ZhCn);
        assert_eq!(UiLocale::from_code("zh_CN.UTF-8"), UiLocale::ZhCn);
        assert_eq!(UiLocale::from_code("en_US"), UiLocale::EnUs);
        assert_eq!(UiLocale::from_code("en-US.UTF-8"), UiLocale::EnUs);
        assert_eq!(UiLocale::try_from_code("bogus"), None);

        // Verify serde_json serializes UiLocale as "zh_CN" / "en_US" and accepts old minimal ReloadTheme JSON.
        assert_eq!(serde_json::to_string(&UiLocale::ZhCn).unwrap(), "\"zh_CN\"");
        assert_eq!(serde_json::to_string(&UiLocale::EnUs).unwrap(), "\"en_US\"");

        let legacy_reload_json = r#"{"reload_theme":{"preset":"niridesk_architectural","dark":true}}"#;
        let parsed: DaemonRequest = serde_json::from_str(legacy_reload_json).unwrap();
        assert_eq!(
            parsed,
            DaemonRequest::reload_theme_simple(Some("niridesk_architectural".to_string()), Some(true))
        );
    }

    #[test]
    fn open_studio_card_serializes_and_validates_card_id_cleanly() {
        assert!(is_valid_studio_card_id("perf-scx-silicon"));
        assert!(is_valid_studio_card_id("a_1-b"));
        assert!(is_valid_studio_card_id(&"x".repeat(64)));
        assert!(!is_valid_studio_card_id(""));
        assert!(!is_valid_studio_card_id(&"x".repeat(65)));
        assert!(!is_valid_studio_card_id("Perf-Upper"));
        assert!(!is_valid_studio_card_id("bad/slash"));
        assert!(!is_valid_studio_card_id("has space"));

        let req = DaemonRequest::OpenStudioCard {
            tab: StudioTab::NetworkRemote,
            card_id: "net-vpn".to_string(),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"open_studio_card\""));
        assert!(json.contains("\"network_remote\""));
        assert!(json.contains("\"net-vpn\""));
        assert_eq!(serde_json::from_str::<DaemonRequest>(&json).unwrap(), req);

        for codec in [WireCodec::Bincode, WireCodec::Json] {
            let env = RpcRequestEnvelope {
                request_id: 77,
                request: req.clone(),
            };
            let frame = encode_frame_to_vec(codec, &env).unwrap();
            let (decoded, _, _): (RpcRequestEnvelope, WireCodec, usize) =
                decode_frame_from_slice(&frame).unwrap();
            assert_eq!(decoded, env);
        }
    }

    #[test]
    fn roundtrip_every_variant_bincode_and_json() {
        for codec in [WireCodec::Bincode, WireCodec::Json] {
            for (idx, req) in sample_requests().into_iter().enumerate() {
                let env = RpcRequestEnvelope {
                    request_id: (idx as u64) + 1,
                    request: req.clone(),
                };
                let encoded = encode_frame_to_vec(codec, &env).expect("encode request");
                let (decoded, parsed_codec, used): (RpcRequestEnvelope, WireCodec, usize) =
                    decode_frame_from_slice(&encoded).expect("decode request");
                assert_eq!(parsed_codec, codec);
                assert_eq!(used, encoded.len());
                assert_eq!(decoded, env);
            }

            let snapshot = ShellStateSnapshot {
                locale: UiLocale::EnUs,
                recording_active: true,
                tray_item_count: 5,
                running_window_count: 11,
                rail_edge: DockEdge::Bottom,
                ..ShellStateSnapshot::default()
            };
            let responses = vec![
                DaemonResponse::Pong {
                    pid: 4242,
                    protocol_version: PROTOCOL_VERSION,
                    timestamp_ns: 1_700_000_000,
                },
                DaemonResponse::StateSnapshot(Box::new(snapshot.clone())),
                DaemonResponse::MonkeyReport(MonkeyProbeReport {
                    ok: true,
                    rss_kib: 18_432,
                    open_fds: 29,
                    mapped_surfaces: vec!["niridesk-rail".to_string(), "niridesk-ai".to_string()],
                    widget_count: 148,
                    last_dispatch_latency_us: 190,
                    dropped_frames: 0,
                    warnings: Vec::new(),
                }),
                DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message: "bad preset".to_string(),
                },
            ];
            for (idx, resp) in responses.into_iter().enumerate() {
                let env = RpcResponseEnvelope {
                    request_id: 9000 + idx as u64,
                    response: resp,
                };
                let encoded = encode_frame_to_vec(codec, &env).expect("encode response");
                let (decoded, parsed_codec, used): (RpcResponseEnvelope, WireCodec, usize) =
                    decode_frame_from_slice(&encoded).expect("decode response");
                assert_eq!(parsed_codec, codec);
                assert_eq!(used, encoded.len());
                assert_eq!(decoded, env);
            }

            let event = DaemonEvent::StateUpdated(Box::new(snapshot));
            let encoded_ev = encode_frame_to_vec(codec, &event).expect("encode event");
            let (decoded_ev, _, _): (DaemonEvent, WireCodec, usize) =
                decode_frame_from_slice(&encoded_ev).expect("decode event");
            assert_eq!(decoded_ev, event);
        }
    }

    #[test]
    fn rejects_corrupted_truncated_and_oversized_frames() {
        let bad_magic = [b'X', b'Y', PROTOCOL_VERSION, 1, 0, 0, 0, 0];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&bad_magic),
            Err(IpcError::InvalidMagic([b'X', b'Y']))
        ));

        let bad_ver = [FRAME_MAGIC[0], FRAME_MAGIC[1], 99, 1, 0, 0, 0, 0];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&bad_ver),
            Err(IpcError::UnsupportedVersion { found: 99 })
        ));

        let bad_codec = [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, 77, 0, 0, 0, 0];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&bad_codec),
            Err(IpcError::UnknownCodec(77))
        ));

        let oversized_len = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
        let oversized = [
            FRAME_MAGIC[0],
            FRAME_MAGIC[1],
            PROTOCOL_VERSION,
            1,
            oversized_len[0],
            oversized_len[1],
            oversized_len[2],
            oversized_len[3],
        ];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&oversized),
            Err(IpcError::FrameTooLarge { .. })
        ));

        let valid = encode_frame_to_vec(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&valid[..valid.len() - 1]),
            Err(IpcError::UnexpectedEof)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_64_client_stress_and_event_broadcast() {
        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-ipc-stress-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&unique_dir).unwrap();
        let sock_path = unique_dir.join("niridesk-shell.sock");

        let listener = bind_unix_listener(&sock_path).await.expect("bind socket");
        let mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "IPC socket must be owner-only 0600");

        // Second bind on live socket must fail with AddrInUse rather than unlinking active socket.
        assert!(bind_unix_listener(&sock_path).await.is_err());

        let (event_tx, _) = broadcast::channel::<DaemonEvent>(256);
        let state = Arc::new(Mutex::new(ShellStateSnapshot::default()));
        let total_handled = Arc::new(AtomicU64::new(0));

        let server_state = Arc::clone(&state);
        let server_counter = Arc::clone(&total_handled);
        let server_events = event_tx.clone();
        let server_handle = spawn_ipc_server(listener, event_tx.clone(), move |req| {
            let state = Arc::clone(&server_state);
            let counter = Arc::clone(&server_counter);
            let events = server_events.clone();
            async move {
                let count = counter.fetch_add(1, Ordering::Relaxed) + 1;
                match req {
                    DaemonRequest::Ping => DaemonResponse::Pong {
                        pid: std::process::id(),
                        protocol_version: PROTOCOL_VERSION,
                        timestamp_ns: count,
                    },
                    DaemonRequest::PerfCycle => {
                        let mut guard = state.lock().await;
                        guard.perf_mode = guard.perf_mode.next();
                        let mode = guard.perf_mode;
                        let auto_enabled = guard.perf_auto;
                        let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
                        DaemonResponse::PerfState { mode, auto_enabled }
                    }
                    DaemonRequest::BarToggle => {
                        let mut guard = state.lock().await;
                        guard.rail_visible = !guard.rail_visible;
                        DaemonResponse::BarState {
                            visible: guard.rail_visible,
                        }
                    }
                    DaemonRequest::GetStateSnapshot => {
                        let guard = state.lock().await;
                        DaemonResponse::StateSnapshot(Box::new(guard.clone()))
                    }
                    DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics) => {
                        DaemonResponse::MonkeyReport(MonkeyProbeReport {
                            ok: true,
                            rss_kib: 16_384,
                            open_fds: 24,
                            mapped_surfaces: vec!["niridesk-rail".to_string()],
                            widget_count: 64,
                            last_dispatch_latency_us: 42,
                            dropped_frames: 0,
                            warnings: Vec::new(),
                        })
                    }
                    _ => DaemonResponse::Ack {
                        message: "ok".to_string(),
                    },
                }
            }
        });

        // Subscribe an event listener client concurrently.
        let mut subscriber = IpcClient::connect_with_codec(&sock_path, WireCodec::Json)
            .await
            .expect("connect subscriber")
            .subscribe_events()
            .await
            .expect("subscribe events");

        let mut client_tasks = Vec::with_capacity(64);
        for client_idx in 0..64usize {
            let path = sock_path.clone();
            client_tasks.push(tokio::spawn(async move {
                let codec = if client_idx % 2 == 0 {
                    WireCodec::Bincode
                } else {
                    WireCodec::Json
                };
                let mut client = IpcClient::connect_with_codec(&path, codec)
                    .await
                    .expect("client connect");
                for step in 0..50usize {
                    let req = match step % 5 {
                        0 => DaemonRequest::Ping,
                        1 => DaemonRequest::PerfCycle,
                        2 => DaemonRequest::BarToggle,
                        3 => DaemonRequest::GetStateSnapshot,
                        _ => DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics),
                    };
                    let resp = client.call(req).await.expect("RPC call succeeded");
                    match step % 5 {
                        0 => assert!(matches!(resp, DaemonResponse::Pong { .. })),
                        1 => assert!(matches!(resp, DaemonResponse::PerfState { .. })),
                        2 => assert!(matches!(resp, DaemonResponse::BarState { .. })),
                        3 => assert!(matches!(resp, DaemonResponse::StateSnapshot(_))),
                        _ => assert!(matches!(
                            resp,
                            DaemonResponse::MonkeyReport(MonkeyProbeReport { ok: true, .. })
                        )),
                    }
                }
            }));
        }

        for task in client_tasks {
            task.await.expect("stress client finished cleanly");
        }

        // Verify all 64 * 50 = 3,200 concurrent RPC calls were processed cleanly.
        assert_eq!(total_handled.load(Ordering::Relaxed), 3_200);

        // Verify event subscriber received live broadcasts.
        let ev = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            subscriber.next_event(),
        )
        .await
        .expect("event did not time out")
        .expect("event decode ok")
        .expect("event present");
        assert!(matches!(ev, DaemonEvent::PerfModeChanged { .. }));

        server_handle.abort();
        let _ = std::fs::remove_dir_all(&unique_dir);
    }

    #[tokio::test]
    async fn bind_unix_listener_preserves_socket_on_non_refused_errors_and_cleans_stale() {
        use std::os::unix::fs::PermissionsExt;

        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-ipc-bind-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sock_dir = unique_dir.join("sockdir");
        let sock_path = sock_dir.join("test.sock");

        // 1. Live listener protects socket with AddrInUse
        let live_listener = bind_unix_listener(&sock_path).await.expect("initial bind");
        assert_eq!(
            std::fs::metadata(&sock_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let second_err = bind_unix_listener(&sock_path)
            .await
            .expect_err("live socket must return AddrInUse");
        assert!(matches!(
            second_err,
            IpcError::Io(ref e) if e.kind() == std::io::ErrorKind::AddrInUse
        ));

        // 2. Non-refused error (EACCES via 0o000 mode when non-root) must NOT unlink socket!
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let perm_res = bind_unix_listener(&sock_path).await;
        if let Err(IpcError::Io(e)) = perm_res {
            assert!(
                matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AddrInUse
                ),
                "unexpected bind error: {e}"
            );
            assert!(
                std::fs::symlink_metadata(&sock_path).is_ok(),
                "socket file must not be unlinked on non-ConnectionRefused errors"
            );
        }

        // 3. Genuinely stale socket (ConnectionRefused after listener dropped) IS cleaned and rebound
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        drop(live_listener);
        let rebound = bind_unix_listener(&sock_path)
            .await
            .expect("stale socket with ConnectionRefused must rebind cleanly");
        drop(rebound);
        let _ = std::fs::remove_dir_all(&unique_dir);
    }

    #[tokio::test]
    async fn read_frame_handles_partial_chunks_and_capped_large_header_eof() {
        use tokio::io::AsyncWriteExt;

        // 1. Valid frame written in 1-byte / partial chunks decodes cleanly
        let frame = encode_frame_to_vec(WireCodec::Json, &DaemonRequest::Ping).unwrap();
        let (mut w, mut r) = tokio::io::duplex(256);
        let split_at = frame.len() / 2;
        tokio::spawn(async move {
            w.write_all(&frame[..split_at]).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            w.write_all(&frame[split_at..]).await.unwrap();
        });
        let (decoded, codec) = read_frame::<_, DaemonRequest>(&mut r)
            .await
            .unwrap()
            .expect("frame present");
        assert_eq!(codec, WireCodec::Json);
        assert_eq!(decoded, DaemonRequest::Ping);

        // 2. Claimed 8 MiB header followed by immediate EOF returns UnexpectedEof without OOM
        let mut fake_hdr = [0_u8; FRAME_HEADER_LEN];
        fake_hdr[..2].copy_from_slice(&FRAME_MAGIC);
        fake_hdr[2] = PROTOCOL_VERSION;
        fake_hdr[3] = WireCodec::Bincode as u8;
        fake_hdr[4..8].copy_from_slice(&(MAX_FRAME_BYTES as u32).to_le_bytes());

        let (mut w2, mut r2) = tokio::io::duplex(64);
        tokio::spawn(async move {
            w2.write_all(&fake_hdr).await.unwrap();
            w2.write_all(b"partial").await.unwrap();
            let _ = w2.shutdown().await;
        });
        let err = read_frame::<_, DaemonRequest>(&mut r2).await.unwrap_err();
        assert!(matches!(err, IpcError::UnexpectedEof));
    }

    #[tokio::test]
    async fn server_recovers_from_lagged_event_stream_and_replies_to_malformed_frames() {
        use tokio::io::AsyncWriteExt;

        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-ipc-fault-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&unique_dir).unwrap();
        let sock_path = unique_dir.join("daemon.sock");

        // Intentionally tiny broadcast capacity (4) to force `RecvError::Lagged`
        let (event_tx, _) = tokio::sync::broadcast::channel::<DaemonEvent>(4);
        let listener = bind_unix_listener(&sock_path).await.unwrap();
        let server_handle = spawn_ipc_server(listener, event_tx.clone(), |req| async move {
            match req {
                DaemonRequest::Ping => DaemonResponse::Pong {
                    pid: 1,
                    protocol_version: PROTOCOL_VERSION,
                    timestamp_ns: 1,
                },
                _ => DaemonResponse::Ack {
                    message: "ok".into(),
                },
            }
        });

        // 1. Subscribe, flood >4 events so subscriber lags, verify subscriber recovers cleanly
        let mut subscriber = IpcClient::connect_with_codec(&sock_path, WireCodec::Bincode)
            .await
            .unwrap()
            .subscribe_events()
            .await
            .unwrap();

        for i in 0..16i64 {
            let _ = event_tx.send(DaemonEvent::ClipboardUpdated {
                entry_id: i,
                mime_type: "text/plain".into(),
                preview: format!("item-{i}"),
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let _ = event_tx.send(DaemonEvent::ClipboardUpdated {
            entry_id: 99,
            mime_type: "text/plain".into(),
            preview: "latest".into(),
        });

        let mut saw_99 = false;
        for _ in 0..8 {
            let ev = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                subscriber.next_event(),
            )
            .await
            .expect("lagged subscriber did not hang")
            .expect("event decode ok")
            .expect("lagged subscriber did not disconnect");
            if matches!(ev, DaemonEvent::ClipboardUpdated { entry_id: 99, .. }) {
                saw_99 = true;
                break;
            }
        }
        assert!(saw_99, "subscriber must survive RecvError::Lagged and receive latest event");
        drop(subscriber);

        // 2. Malformed magic bytes + oversized frame header receive `DaemonResponse::Error`
        let mut bad_stream = tokio::net::UnixStream::connect(&sock_path).await.unwrap();
        bad_stream.write_all(b"BADMAGIC").await.unwrap();
        let (resp1, _) = read_frame::<_, RpcResponseEnvelope>(&mut bad_stream)
            .await
            .unwrap()
            .expect("malformed frame must receive Error envelope");
        assert!(matches!(
            resp1.response,
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            }
        ));

        let mut oversized_stream = tokio::net::UnixStream::connect(&sock_path).await.unwrap();
        let mut oversized_hdr = [0_u8; FRAME_HEADER_LEN];
        oversized_hdr[..2].copy_from_slice(&FRAME_MAGIC);
        oversized_hdr[2] = PROTOCOL_VERSION;
        oversized_hdr[3] = WireCodec::Json as u8;
        oversized_hdr[4..8].copy_from_slice(&((MAX_FRAME_BYTES as u32) + 1024).to_le_bytes());
        oversized_stream.write_all(&oversized_hdr).await.unwrap();
        let (resp2, _) = read_frame::<_, RpcResponseEnvelope>(&mut oversized_stream)
            .await
            .unwrap()
            .expect("oversized frame must receive Error envelope");
        assert!(matches!(
            resp2.response,
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            }
        ));

        server_handle.abort();
        let _ = std::fs::remove_dir_all(&unique_dir);
    }

    #[tokio::test]
    async fn client_timeout_and_graceful_server_shutdown_preserve_replaced_socket() {
        use std::time::Duration;

        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-ipc-shutdown-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&unique_dir);
        std::fs::create_dir_all(&unique_dir).unwrap();

        // 1. Wedged server that accepts but never replies triggers TimedOut on `send_oneshot_with_timeout`
        let wedged_sock = unique_dir.join("wedged.sock");
        let wedged_listener = bind_unix_listener(&wedged_sock).await.unwrap();
        let wedged_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = wedged_listener.accept().await {
                held.push(stream);
            }
        });
        let err = IpcClient::send_oneshot_with_timeout(
            &wedged_sock,
            DaemonRequest::Ping,
            Duration::from_millis(80),
        )
        .await
        .expect_err("wedged IPC server must time out cleanly");
        assert!(matches!(
            err,
            IpcError::Io(ref e) if e.kind() == std::io::ErrorKind::TimedOut
        ));
        wedged_task.abort();

        // 2. Managed `IpcServerHandle::shutdown` stops active subscribers and unlinks owned socket
        let live_sock = unique_dir.join("live.sock");
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(8);
        let live_listener = bind_unix_listener(&live_sock).await.unwrap();
        let srv_handle =
            spawn_ipc_server_with_shutdown(live_listener, Some(&live_sock), event_tx, |_| async {
                DaemonResponse::Ack {
                    message: "ok".into(),
                }
            });
        let mut sub = IpcClient::connect(&live_sock)
            .await
            .unwrap()
            .subscribe_events()
            .await
            .unwrap();
        srv_handle.shutdown().await;
        assert!(!live_sock.exists(), "owned socket must be removed on clean shutdown");
        // Subscriber observes clean EOF without server panic
        assert!(matches!(sub.next_event().await, Ok(None) | Err(_)));

        // 3. Shutdown must NOT unlink a newer socket path whose `(dev, ino)` changed!
        let replaced_sock = unique_dir.join("replaced.sock");
        let (ev_tx2, _) = broadcast::channel::<DaemonEvent>(8);
        let l1 = bind_unix_listener(&replaced_sock).await.unwrap();
        let h1 = spawn_ipc_server_with_shutdown(l1, Some(&replaced_sock), ev_tx2, |_| async {
            DaemonResponse::Ack {
                message: "v1".into(),
            }
        });
        std::fs::remove_file(&replaced_sock).unwrap();
        let _l2 = tokio::net::UnixListener::bind(&replaced_sock).unwrap();
        h1.shutdown().await;
        assert!(
            replaced_sock.exists(),
            "shutdown must never unlink a newer daemon socket with different inode"
        );

        let _ = std::fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn fuzz_decode_frame_from_slice_never_panics_over_1200_inputs() {
        let mut seed: u64 = 0x369D_EA0F_31A5_3F85;

        // Valid baseline frames for header mutation + truncation
        let baseline_req = encode_frame_to_vec(
            WireCodec::Json,
            &RpcRequestEnvelope {
                request_id: 1,
                request: DaemonRequest::Ping,
            },
        )
        .unwrap();
        let baseline_bin = encode_frame_to_vec(
            WireCodec::Bincode,
            &DaemonEvent::ClipboardUpdated {
                entry_id: 7,
                mime_type: "text/plain".into(),
                preview: "hello".into(),
            },
        )
        .unwrap();

        for cut in 0..=baseline_req.len() {
            let _ = decode_frame_from_slice::<RpcRequestEnvelope>(&baseline_req[..cut]);
        }
        for cut in 0..=baseline_bin.len() {
            let _ = decode_frame_from_slice::<DaemonEvent>(&baseline_bin[..cut]);
        }

        // 1,200 corrupted headers (invalid magic, versions, codecs, oversized lengths, truncated/garbled payloads)
        for i in 0..1200 {
            let mut buf = if i % 3 == 0 {
                baseline_req.clone()
            } else if i % 3 == 1 {
                baseline_bin.clone()
            } else {
                vec![FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, WireCodec::Bincode as u8, 8, 0, 0, 0]
            };
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let extra = ((seed >> 40) as usize) % 64;
            for _ in 0..extra {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                buf.push((seed >> 56) as u8);
            }
            if !buf.is_empty() {
                let flips = (i % 5) + 1;
                for _ in 0..flips {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let pos = ((seed >> 32) as usize) % buf.len();
                    buf[pos] ^= (seed >> 24) as u8;
                }
            }
            let _ = decode_frame_from_slice::<RpcRequestEnvelope>(&buf);
            let _ = decode_frame_from_slice::<DaemonEvent>(&buf);
        }
    }

    #[tokio::test]
    async fn slow_stalled_ipc_clients_timeout_without_starving_healthy_pings() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::sync::watch;

        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-ipc-slow-dos-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&unique_dir);
        std::fs::create_dir_all(&unique_dir).unwrap();
        let sock_path = unique_dir.join("slow.sock");

        let listener = bind_unix_listener(&sock_path).await.unwrap();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(8);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        // Cap at 4 concurrent clients with a short 80ms read timeout to verify slot reclamation
        let srv = transport::spawn_ipc_server_loop_with_limits(
            listener,
            event_tx,
            |req| async move {
                match req {
                    DaemonRequest::Ping => DaemonResponse::Pong {
                        pid: 1,
                        protocol_version: PROTOCOL_VERSION,
                        timestamp_ns: 1,
                    },
                    _ => DaemonResponse::Ack {
                        message: "ok".into(),
                    },
                }
            },
            shutdown_rx,
            4,
            Duration::from_millis(80),
            Duration::from_millis(80),
        );

        // 1. Open 3 half-frame stalled clients (never finish 8-byte header)
        let mut stalled = Vec::new();
        for _ in 0..3 {
            let mut s = tokio::net::UnixStream::connect(&sock_path).await.unwrap();
            s.write_all(&FRAME_MAGIC).await.unwrap();
            stalled.push(s);
        }

        // 2. Healthy concurrent Ping must succeed immediately (<100ms) despite stalled peers
        let ping_res = tokio::time::timeout(
            Duration::from_millis(100),
            IpcClient::send_oneshot(&sock_path, DaemonRequest::Ping),
        )
        .await
        .expect("healthy Ping starved by stalled clients")
        .unwrap();
        assert!(matches!(ping_res, DaemonResponse::Pong { .. }));

        // 3. Stalled clients are dropped once read_timeout (80ms) elapses, freeing all slots for fresh clients
        tokio::time::sleep(Duration::from_millis(120)).await;
        for s in &mut stalled {
            let mut tmp = [0_u8; 8];
            let n = tokio::time::timeout(Duration::from_millis(100), s.read(&mut tmp))
                .await
                .expect("stalled socket should close on server timeout")
                .unwrap_or(0);
            assert_eq!(n, 0, "server must close stalled client connection on read timeout");
        }
        for _ in 0..4 {
            let r = IpcClient::send_oneshot(&sock_path, DaemonRequest::Ping)
                .await
                .unwrap();
            assert!(matches!(r, DaemonResponse::Pong { .. }));
        }

        let _ = shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_millis(350), srv).await;
        let _ = std::fs::remove_dir_all(&unique_dir);
    }
}
