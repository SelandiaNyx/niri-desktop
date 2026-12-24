//! Protocol compatibility, `bincode`/`serde_json` round-trip, frame header validation, and
//! 1,200-input corrupted-frame fuzz tests for `niridesk-ipc`.

use crate::*;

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
