//! Protocol compatibility, `StudioTab`/`UiLocale` resolution, `bincode`/`serde_json`
//! round-trips, and canonical Bidi validation tests for `niridesk-ipc`.

use crate::*;

mod probe;
mod reviewed_media;
mod scenes;

const CANONICAL_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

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
        DaemonRequest::ReloadRailLayoutReviewed { revision: [42; 32] },
        DaemonRequest::WallpaperReviewed { revision: [7; 32], intent: protocol::WallpaperIntent::Choose { path: "test.mp4".into() } },
        DaemonRequest::WallpaperReviewed { revision: [8; 32], intent: protocol::WallpaperIntent::Apply },
        DaemonRequest::RailPlacement { revision: [57; 32], apply: false },
        DaemonRequest::RailPlacement { revision: [57; 32], apply: true },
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
        DaemonRequest::ReloadLanguage,
        DaemonRequest::ReloadNightLight,
        DaemonRequest::Performance(PerformanceAction::Inspect),
        DaemonRequest::Performance(PerformanceAction::SetMode { revision: [13; 32], mode: PerfMode::Gaming }),
        DaemonRequest::Performance(PerformanceAction::SetAuto { revision: [24; 32], enabled: false }),
        DaemonRequest::Performance(PerformanceAction::Undo { revision: [42; 32] }),
        DaemonRequest::ReloadAppearance { revision: [51; 32] },
        DaemonRequest::ReloadDayNightSchedule { revision: [52; 32], resume: false },
        DaemonRequest::Scene(SceneAction::Inspect(Some(SceneGoal::Apply(SceneProfile::Gaming)))),
        DaemonRequest::Scene(SceneAction::Confirm { revision: [5; 32] }),
        DaemonRequest::Scene(SceneAction::Open(SceneGoal::Undo)),
        DaemonRequest::Scene(SceneAction::Quiet { before: false }),
        DaemonRequest::BrightnessTarget { key: [17; 32], select: true },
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
            DaemonResponse::RailPlacement(protocol::RailPlacementStatus::Fallback),
            DaemonResponse::RailLayoutLoaded {revision:[42;32]},
            DaemonResponse::WallpaperApplied {
                requested: [3;32], current: [4;32],
                presentation: protocol::WallpaperPresentation::Independent { active: 2, offline: 1 },
            },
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

#[test]
fn protocol_one_legacy_language_frames_are_unchanged_and_reload_is_appended() {
    // Captured fixed-width protocol-1 discriminants. Compare actual transport
    // bytes both ways, not just a round trip through the same current enum.
    assert_eq!(PROTOCOL_VERSION, 1);
    let schedule = [&[66, 0, 0, 0][..], &[52; 32], &[1]].concat();
    let appearance = [&[65, 0, 0, 0][..], &[51; 32]].concat();
    let target_bytes = [&[62, 0, 0, 0][..], &[17; 32], &[1]].concat();
    for (request, payload) in [
        (DaemonRequest::SetLocale { locale: UiLocale::EnUs }, &[15, 0, 0, 0, 1, 0, 0, 0][..]),
        (DaemonRequest::Ping, &[42, 0, 0, 0]),
        (DaemonRequest::SetClockTimezone { sync_with_system: true, timezone: None }, &[46, 0, 0, 0, 1, 0]),
        (DaemonRequest::ToggleOverview, &[60, 0, 0, 0]),
        (DaemonRequest::ReloadLanguage, &[61, 0, 0, 0]),
        (DaemonRequest::ReloadNightLight, &[63, 0, 0, 0]),
        (DaemonRequest::Performance(PerformanceAction::Inspect), &[64, 0, 0, 0, 0, 0, 0, 0]),
        (DaemonRequest::BrightnessTarget { key: [17; 32], select: true }, &target_bytes),
        (DaemonRequest::ReloadAppearance { revision: [51; 32] }, &appearance),
        (DaemonRequest::ReloadDayNightSchedule { revision: [52; 32], resume: true }, &schedule),
        (DaemonRequest::Scene(SceneAction::Inspect(None)), &[67, 0, 0, 0, 0, 0, 0, 0, 0]),
    ] {
        let mut expected = vec![b'N', b'D', 1, 1, payload.len() as u8, 0, 0, 0];
        expected.extend_from_slice(payload);
        assert_eq!(encode_frame_to_vec(WireCodec::Bincode, &request).unwrap(), expected);
        assert_eq!(decode_frame_from_slice::<DaemonRequest>(&expected).unwrap().0, request);
    }
}

#[test]
fn performance_review_distinguishes_saved_preferences_from_a_temporary_hold() {
    let mut view = PerformanceReview {
        revision: [7; 32],
        saved: PerformanceSettings { mode: PerfMode::Balanced, auto_enabled: true },
        power: Some(PowerStatus {
            active: PowerProfile::Performance, saver: true, balanced: true, performance: true,
            held_elsewhere: false, degraded: Some(false),
        }),
        temporary_game: true,
        undo: Some(PerformanceUndo {
            saved: PerformanceSettings { mode: PerfMode::Eco, auto_enabled: false },
            restore_power: None,
        }),
    };
    assert_eq!(view.effective_mode(), PerfMode::Gaming);
    for codec in [WireCodec::Bincode, WireCodec::Json] {
        let reply = DaemonResponse::PerformanceReview(view);
        let bytes = encode_frame_to_vec(codec, &reply).unwrap();
        assert_eq!(decode_frame_from_slice::<DaemonResponse>(&bytes).unwrap().0, reply);
    }
    view.temporary_game = false;
    assert_eq!(view.effective_mode(), PerfMode::Balanced);
    assert_eq!(PerfMode::Gaming.ppd_profile(), PowerProfile::Performance.name());
}
