//! Shared binary (`bincode`) & JSON (`serde_json`) Unix domain socket RPC and event protocol
//! for the Selandia Nyx native Wayland desktop suite.

pub mod framing;
pub mod protocol;
pub mod transport;

pub use framing::{
    FRAME_HEADER_LEN, FRAME_MAGIC, IpcError, MAX_FRAME_BYTES, WireCodec, decode_frame_from_slice,
    decode_payload, encode_frame_to_vec, encode_payload, read_frame, write_frame,
};
pub use protocol::{
    DEFAULT_SOCKET_NAME, DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode,
    MediaCommand, MonkeyAction, MonkeyProbeReport, OsdPayload, PROTOCOL_VERSION, PerfMode,
    RpcRequestEnvelope, RpcResponseEnvelope, ShellStateSnapshot, ShellSurface, StudioTab,
    SurfaceAction, UiLocale, default_socket_path,
};
pub use transport::{IpcClient, IpcEventStream, bind_unix_listener, spawn_ipc_server};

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
            DaemonRequest::SetLocale {
                locale: UiLocale::EnUs,
            },
            DaemonRequest::ScreenRecordToggle,
            DaemonRequest::OcrCapture,
            DaemonRequest::WallpaperCycle,
            DaemonRequest::WallpaperSet {
                path: "/usr/share/backgrounds/nyx.webp".to_string(),
            },
            DaemonRequest::WallpaperReloadDisplay,
            DaemonRequest::PerfCycle,
            DaemonRequest::PerfSet {
                mode: PerfMode::Performance,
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
            },
            DaemonRequest::reload_theme_simple(Some("nyx_architectural".to_string()), Some(false)),
            DaemonRequest::VolumeStep { delta: 5 },
            DaemonRequest::VolumeMuteToggle,
            DaemonRequest::MicMuteToggle,
            DaemonRequest::BrightnessStep { delta: -5 },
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
        ];

        for tab in StudioTab::ALL {
            reqs.push(DaemonRequest::Studio(Some(tab)));
        }

        reqs
    }

    #[test]
    fn studio_tab_10_domains_and_legacy_slugs_resolve_cleanly() {
        assert_eq!(StudioTab::ALL.len(), 10);
        assert_eq!(ShellSurface::AiDrawer.namespace(), "selandia-ai");

        // Canonical roundtrip for all 10 domains.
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

        let legacy_reload_json = r#"{"reload_theme":{"preset":"nyx_architectural","dark":true}}"#;
        let parsed: DaemonRequest = serde_json::from_str(legacy_reload_json).unwrap();
        assert_eq!(
            parsed,
            DaemonRequest::reload_theme_simple(Some("nyx_architectural".to_string()), Some(true))
        );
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
                    mapped_surfaces: vec!["selandia-rail".to_string(), "selandia-ai".to_string()],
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

        let bad_ver = [b'S', b'N', 99, 1, 0, 0, 0, 0];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&bad_ver),
            Err(IpcError::UnsupportedVersion { found: 99 })
        ));

        let bad_codec = [b'S', b'N', PROTOCOL_VERSION, 77, 0, 0, 0, 0];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&bad_codec),
            Err(IpcError::UnknownCodec(77))
        ));

        let oversized_len = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
        let oversized = [
            b'S',
            b'N',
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
            "selandia-ipc-stress-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&unique_dir).unwrap();
        let sock_path = unique_dir.join("selandia-shell.sock");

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
                            mapped_surfaces: vec!["selandia-rail".to_string()],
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
}
