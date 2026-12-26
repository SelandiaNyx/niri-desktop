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
        DaemonRequest::SubscribeEvents,
        DaemonRequest::CastSetWindow { id: None },
        DaemonRequest::CastSetWindow { id: Some(42) },
        DaemonRequest::CastSetMonitor { output: None },
        DaemonRequest::CastSetMonitor { output: Some("eDP-1".to_string()) },
        DaemonRequest::CastClearTarget,
        DaemonRequest::CastStop { session_id: 99 },
        DaemonRequest::CastStopAll,
        DaemonRequest::WorkspaceRename { name: "code".to_string(), workspace: None },
        DaemonRequest::WorkspaceRename { name: "web".to_string(), workspace: Some("2".to_string()) },
        DaemonRequest::WorkspaceClearName { workspace: None },
        DaemonRequest::WorkspaceClearName { workspace: Some("2".to_string()) },
        DaemonRequest::ToggleOverview,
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

const CANONICAL_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

#[test]
fn frame_header_truncations_error_precedence_and_magic_case_sensitivity() {
    assert_eq!(WireCodec::from_byte(0), None);
    assert_eq!(WireCodec::from_byte(1), Some(WireCodec::Bincode));
    assert_eq!(WireCodec::from_byte(2), Some(WireCodec::Json));
    assert_eq!(WireCodec::from_byte(3), None);
    assert_eq!(WireCodec::from_byte(127), None);
    assert_eq!(WireCodec::from_byte(u8::MAX), None);

    // Every truncated header prefix (0..FRAME_HEADER_LEN), even with invalid magic, yields EOF.
    let garbage_hdr = [b'?', b'!', 99, 255, 0xFF, 0xFF, 0xFF, 0xFF];
    for len in 0..FRAME_HEADER_LEN {
        assert!(
            matches!(
                decode_frame_from_slice::<DaemonRequest>(&garbage_hdr[..len]),
                Err(IpcError::UnexpectedEof)
            ),
            "truncated header len={len} must return UnexpectedEof"
        );
    }

    // Strict case-sensitive 2-byte magic validation.
    for bad_magic in [*b"nD", *b"Nd", *b"OD", *b"NE", [0, 0]] {
        let hdr = [bad_magic[0], bad_magic[1], 99, 255, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&hdr),
            Err(IpcError::InvalidMagic(m)) if m == bad_magic
        ));
    }

    // Header validation precedence: magic -> version -> codec -> length -> payload EOF.
    for bad_ver in [0_u8, 2, u8::MAX] {
        let hdr = [FRAME_MAGIC[0], FRAME_MAGIC[1], bad_ver, 255, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&hdr),
            Err(IpcError::UnsupportedVersion { found }) if found == bad_ver
        ));
    }

    for bad_codec in [0_u8, 3, u8::MAX] {
        let hdr = [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, bad_codec, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&hdr),
            Err(IpcError::UnknownCodec(c)) if c == bad_codec
        ));
    }
}

#[test]
fn frame_length_bounds_exact_limit_zero_payload_and_concatenated_streams() {
    let make_hdr = |codec: WireCodec, len: u32| {
        let mut hdr = [0_u8; FRAME_HEADER_LEN];
        hdr[..2].copy_from_slice(&FRAME_MAGIC);
        hdr[2] = PROTOCOL_VERSION;
        hdr[3] = codec as u8;
        hdr[4..8].copy_from_slice(&len.to_le_bytes());
        hdr
    };

    // Exact MAX_FRAME_BYTES passes the header cap check and fails with UnexpectedEof when truncated.
    let exact_cap_hdr = make_hdr(WireCodec::Bincode, MAX_FRAME_BYTES as u32);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&exact_cap_hdr),
        Err(IpcError::UnexpectedEof)
    ));

    // MAX_FRAME_BYTES + 1 and u32::MAX fail immediately with exact reported size.
    let over_one_hdr = make_hdr(WireCodec::Json, (MAX_FRAME_BYTES as u32) + 1);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&over_one_hdr),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));
    let u32_max_hdr = make_hdr(WireCodec::Bincode, u32::MAX);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&u32_max_hdr),
        Err(IpcError::FrameTooLarge { size }) if size == u32::MAX as usize
    ));

    // Exact MAX_FRAME_BYTES JSON payload round-trips; MAX_FRAME_BYTES + 1 is rejected on encode/decode.
    let exact_json_str = "a".repeat(MAX_FRAME_BYTES - 2);
    let exact_payload = encode_payload(WireCodec::Json, &exact_json_str).unwrap();
    assert_eq!(exact_payload.len(), MAX_FRAME_BYTES);
    let decoded_str: String = decode_payload(WireCodec::Json, &exact_payload).unwrap();
    assert_eq!(decoded_str.len(), exact_json_str.len());

    let over_json_str = "a".repeat(MAX_FRAME_BYTES - 1);
    assert!(matches!(
        encode_payload(WireCodec::Json, &over_json_str),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));

    let over_raw = vec![0_u8; MAX_FRAME_BYTES + 1];
    assert!(matches!(
        decode_payload::<u32>(WireCodec::Bincode, &over_raw),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));
    assert!(matches!(
        decode_payload::<String>(WireCodec::Json, &over_raw),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));

    // Zero-length payload: `()` succeeds in Bincode with exact header size; non-unit types fail.
    let unit_frame = encode_frame_to_vec(WireCodec::Bincode, &()).unwrap();
    assert_eq!(unit_frame.len(), FRAME_HEADER_LEN);
    let ((), unit_codec, unit_used): ((), WireCodec, usize) =
        decode_frame_from_slice(&unit_frame).unwrap();
    assert_eq!(unit_codec, WireCodec::Bincode);
    assert_eq!(unit_used, FRAME_HEADER_LEN);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&make_hdr(WireCodec::Bincode, 0)),
        Err(IpcError::Bincode(_))
    ));
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&make_hdr(WireCodec::Json, 0)),
        Err(IpcError::Json(_))
    ));

    // Back-to-back mixed-codec frames decode sequentially with exact consumed byte offsets.
    let first = encode_frame_to_vec(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    let second = encode_frame_to_vec(WireCodec::Json, &DaemonRequest::ToggleOverview).unwrap();
    let mut combined = Vec::with_capacity(first.len() + second.len());
    combined.extend_from_slice(&first);
    combined.extend_from_slice(&second);
    let (req1, codec1, used1): (DaemonRequest, WireCodec, usize) =
        decode_frame_from_slice(&combined).unwrap();
    assert_eq!((req1, codec1, used1), (DaemonRequest::Ping, WireCodec::Bincode, first.len()));
    let (req2, codec2, used2): (DaemonRequest, WireCodec, usize) =
        decode_frame_from_slice(&combined[used1..]).unwrap();
    assert_eq!(
        (req2, codec2, used2),
        (DaemonRequest::ToggleOverview, WireCodec::Json, second.len())
    );
    assert_eq!(used1 + used2, combined.len());
}

#[test]
fn frame_rejects_trailing_garbage_cross_codec_mismatch_and_defaults_optional_json() {
    let wrap = |codec: WireCodec, payload: &[u8]| {
        let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
        frame.extend_from_slice(&FRAME_MAGIC);
        frame.push(PROTOCOL_VERSION);
        frame.push(codec as u8);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        frame
    };

    // Trailing garbage bytes inside declared frame length fail closed for both codecs.
    let mut bin_trailing = encode_payload(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    bin_trailing.push(0xFF);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Bincode, &bin_trailing)),
        Err(IpcError::Bincode(_))
    ));
    let mut json_trailing = encode_payload(WireCodec::Json, &DaemonRequest::Ping).unwrap();
    json_trailing.extend_from_slice(b" garbage");
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Json, &json_trailing)),
        Err(IpcError::Json(_))
    ));

    // Cross-codec header/payload mismatches fail cleanly without panicking.
    let bin_ok = encode_payload(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    let json_ok = encode_payload(WireCodec::Json, &DaemonRequest::Ping).unwrap();
    assert!(decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Json, &bin_ok)).is_err());
    assert!(decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Bincode, &json_ok)).is_err());

    // Minimal JSON payloads omit `#[serde(default)]` optional fields cleanly.
    let cases = [
        (r#"{"cast_set_window":{}}"#, DaemonRequest::CastSetWindow { id: None }),
        (r#"{"cast_set_monitor":{}}"#, DaemonRequest::CastSetMonitor { output: None }),
        (
            r#"{"workspace_rename":{"name":"dev"}}"#,
            DaemonRequest::WorkspaceRename { name: "dev".to_string(), workspace: None },
        ),
        (r#"{"workspace_clear_name":{}}"#, DaemonRequest::WorkspaceClearName { workspace: None }),
        (
            r#"{"set_rail_style":{"style":"unified"}}"#,
            DaemonRequest::SetRailStyle { style: RailStyle::UnifiedSpine, show_telemetry: None },
        ),
        (
            r#"{"perf_set":{"mode":"gaming"}}"#,
            DaemonRequest::PerfSet { mode: PerfMode::Gaming, auto_enabled: None },
        ),
        (
            r#"{"set_night_light":{"enabled":true}}"#,
            DaemonRequest::SetNightLight { enabled: true, kelvin: None },
        ),
        (
            r#"{"set_clock_timezone":{"sync_with_system":true}}"#,
            DaemonRequest::SetClockTimezone { sync_with_system: true, timezone: None },
        ),
    ];
    for (raw, expected) in cases {
        let parsed: DaemonRequest = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected, "minimal JSON '{raw}' mismatch");
    }
}

#[tokio::test]
async fn async_read_frame_handles_eof_truncation_bad_headers_and_mixed_codecs() {
    use tokio::io::AsyncWriteExt;

    // 1. Clean stream boundary EOF returns Ok(None).
    let (w_eof, mut r_eof) = tokio::io::duplex(32);
    drop(w_eof);
    assert!(read_frame::<_, DaemonRequest>(&mut r_eof).await.unwrap().is_none());

    // 2. Truncated header bytes (1..FRAME_HEADER_LEN) return UnexpectedEof.
    for len in 1..FRAME_HEADER_LEN {
        let (mut w, mut r) = tokio::io::duplex(32);
        let prefix = vec![FRAME_MAGIC[0]; len];
        w.write_all(&prefix).await.unwrap();
        drop(w);
        assert!(matches!(
            read_frame::<_, DaemonRequest>(&mut r).await,
            Err(IpcError::UnexpectedEof)
        ));
    }

    // 3. Malformed headers return exact error variants asynchronously.
    let over = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
    let bad_headers = [
        [b'A', b'B', PROTOCOL_VERSION, 1, 0, 0, 0, 0],
        [FRAME_MAGIC[0], FRAME_MAGIC[1], 42, 1, 0, 0, 0, 0],
        [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, 9, 0, 0, 0, 0],
        [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, 1, over[0], over[1], over[2], over[3]],
    ];
    for (idx, hdr) in bad_headers.into_iter().enumerate() {
        let (mut w, mut r) = tokio::io::duplex(32);
        w.write_all(&hdr).await.unwrap();
        drop(w);
        let err = read_frame::<_, DaemonRequest>(&mut r).await.unwrap_err();
        match idx {
            0 => assert!(matches!(err, IpcError::InvalidMagic([b'A', b'B']))),
            1 => assert!(matches!(err, IpcError::UnsupportedVersion { found: 42 })),
            2 => assert!(matches!(err, IpcError::UnknownCodec(9))),
            _ => assert!(matches!(err, IpcError::FrameTooLarge { size } if size == MAX_FRAME_BYTES + 1)),
        }
    }

    // 4. Sequential mixed-codec write_frame / read_frame followed by clean EOF.
    let (mut w, mut r) = tokio::io::duplex(512);
    write_frame(&mut w, WireCodec::Bincode, &DaemonRequest::Ping).await.unwrap();
    write_frame(&mut w, WireCodec::Json, &DaemonRequest::CastClearTarget)
        .await
        .unwrap();
    drop(w);
    let (req1, codec1) = read_frame::<_, DaemonRequest>(&mut r).await.unwrap().unwrap();
    let (req2, codec2) = read_frame::<_, DaemonRequest>(&mut r).await.unwrap().unwrap();
    assert_eq!((req1, codec1), (DaemonRequest::Ping, WireCodec::Bincode));
    assert_eq!((req2, codec2), (DaemonRequest::CastClearTarget, WireCodec::Json));
    assert!(read_frame::<_, DaemonRequest>(&mut r).await.unwrap().is_none());
}

#[test]
fn canonical_17_bidi_chars_rejected_in_ids_and_slugs_but_preserved_in_wire_strings() {
    for bad in ["\0", "\n", "\r", "\t", " a", "a ", "A", "a.b", "a:b"] {
        assert!(!is_valid_studio_card_id(bad), "card id {bad:?} must be rejected");
    }

    for ch in CANONICAL_BIDI_CHARS {
        assert!(!is_valid_studio_card_id(&format!("{ch}card-id")));
        assert!(!is_valid_studio_card_id(&format!("card{ch}id")));
        assert!(!is_valid_studio_card_id(&format!("card-id{ch}")));
        assert_eq!(StudioTab::from_slug(&format!("home{ch}")), None);
        assert_eq!(DockEdge::from_slug(&format!("{ch}left")), None);
        assert_eq!(RailStyle::from_slug(&format!("unified{ch}")), None);
        assert_eq!(PerfMode::from_slug(&format!("gam{ch}ing")), None);
        assert_eq!(UiLocale::try_from_code(&format!("{ch}en_US")), None);
        assert_eq!(UiLocale::try_from_code(&format!("en{ch}_US")), None);
    }

    // Wire framing preserves arbitrary valid UTF-8 strings containing all 17 canonical Bidi chars.
    let bidi_text: String = CANONICAL_BIDI_CHARS.iter().copied().collect();
    let req = DaemonRequest::WorkspaceRename {
        name: format!("pre-{bidi_text}-post"),
        workspace: Some("1".to_string()),
    };
    let ev = DaemonEvent::ClipboardUpdated {
        entry_id: -7,
        mime_type: "text/plain;charset=utf-8".to_string(),
        preview: format!("clip-{bidi_text}"),
    };
    for codec in [WireCodec::Bincode, WireCodec::Json] {
        let req_frame = encode_frame_to_vec(codec, &req).unwrap();
        let (req_out, _, _): (DaemonRequest, WireCodec, usize) =
            decode_frame_from_slice(&req_frame).unwrap();
        assert_eq!(req_out, req);

        let ev_frame = encode_frame_to_vec(codec, &ev).unwrap();
        let (ev_out, _, _): (DaemonEvent, WireCodec, usize) =
            decode_frame_from_slice(&ev_frame).unwrap();
        assert_eq!(ev_out, ev);
    }
}
