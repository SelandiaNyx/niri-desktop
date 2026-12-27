//! Unit tests for `niridesk-stage` NDJSON wire serialization, sanitization, and socket path rules.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::types::{current_uid, resolve_stage_socket_path_from, sanitize_label};
use super::*;

#[test]
fn roundtrips_every_request_response_and_event_variant() {
    let requests = vec![
        StageRequest::Ping,
        StageRequest::LoadWallpaper {
            path: "/usr/share/backgrounds/sample.jpg".to_string(),
            display: StageDisplayPrefs {
                fit_mode: StageWallpaperFitMode::Contain,
                align_x: 0.25,
                align_y: 0.75,
                zoom: 1.4,
                bg_color: "#112233".to_string(),
                blur_backdrop: false,
            },
        },
        StageRequest::ClearWallpaper,
        StageRequest::SetDisplayPrefs {
            display: StageDisplayPrefs::default(),
        },
        StageRequest::SetTheme {
            preset_id: "miku_blueprint".to_string(),
            dark: true,
            eye_care: Some("comfort".to_string()),
            corner_profile: Some("soft_tactile".to_string()),
            reduced_motion: true,
            opacity_override: Some(0.88),
            optical_frost_ring: true,
            dynamic_seed_hex: Some("#39c5bb".to_string()),
            dynamic_variant: Some("vibrant".to_string()),
            hue_nudge_deg: 12.0,
            chroma_scale: 1.15,
        },
        StageRequest::SetWindowAdjacent { adjacent: true },
        StageRequest::SetRailEdge {
            edge: "right".to_string(),
        },
        StageRequest::SyncRailState {
            state: Box::new(StageRailState {
                rail_visible: true,
                rail_style: "floating_islands".to_string(),
                dock_edge: "top".to_string(),
                locale: "zh_CN".to_string(),
                workspaces: vec![
                    StageRailWorkspace {
                        id: 10,
                        idx: 1,
                        name: Some("main".to_string()),
                        active: true,
                        occupied: true,
                        column_count: 2,
                    },
                    StageRailWorkspace {
                        id: 11,
                        idx: 2,
                        name: None,
                        active: false,
                        occupied: false,
                        column_count: 0,
                    },
                ],
                apps: vec![StageRailApp {
                    window_id: 42,
                    app_id: "Alacritty".to_string(),
                    title: "fish".to_string(),
                    label: "AL".to_string(),
                    focused: true,
                    window_count: 2,
                    icon_hash: Some(0x1234_5678),
                }],
                clock_primary: "05:45".to_string(),
                clock_secondary: Some("12/20".to_string()),
                recording_active: true,
                recording_label: Some("00:12".to_string()),
                focus_timer_label: Some("24:59".to_string()),
                media_present: true,
                media_playing: true,
                media_label: Some("Track".to_string()),
                media_progress_permille: Some(420),
                media_island_open: true,
                show_telemetry: true,
                cpu_pct: 22,
                cpu_temp_c: Some(46),
                gpu_pct: 14,
                gpu_temp_c: Some(41),
                mem_pct: 41,
                mem_temp_c: Some(32),
                net_pct: 5,
                mem_used_label: Some("12G".to_string()),
                net_label: Some("1.2M".to_string()),
                net_rx_label: Some("1.2M".to_string()),
                net_tx_label: Some("180K".to_string()),
                net_rx_active: true,
                net_tx_active: true,
                tray_items: vec![StageRailTrayItem {
                    item_id: ":1.42/StatusNotifierItem".to_string(),
                    label: "Fcitx5".to_string(),
                    has_menu: true,
                    icon_hash: 0xDEAD_BEEF_CAFE_0001,
                }],
                tray_total_count: 4,
                volume_pct: 80,
                volume_muted: false,
                mic_muted: true,
                net_connected: true,
                net_wifi: false,
                bt_enabled: true,
                bt_connected: true,
                idle_inhibited: true,
                brightness_pct: Some(70),
                wireless_battery_pct: Some(92),
                unread_notifications: 3,
                dnd_enabled: false,
                perf_mode: "performance".to_string(),
                active_cast_count: 1,
                active_cast_dynamic: true,
                active_cast_label: Some("CAST".to_string()),
                ui_icons: vec![StageRailUiIcon {
                    slot: "brand".to_string(),
                    icon_hash: 0xABCD_0001,
                }],
                ..StageRailState::default()
            }),
        },
        StageRequest::UploadTrayIcon {
            icon_hash: 0xDEAD_BEEF_CAFE_0001,
            width: 2,
            height: 2,
            rgba_b64: encode_rgba_base64(&[255; 16]),
        },
        StageRequest::ShowOsd {
            state: Box::new(StageOsdState {
                title: "PipeWire".to_string(),
                value_label: Some("84%".to_string()),
                progress: Some(0.84),
                icon_slot: Some("vol".to_string()),
                swatch_rgb: None,
                tone: StageOsdTone::Normal,
                bottom_margin_px: 64,
                timeout_ms: 1400,
            }),
        },
        StageRequest::HideOsd,
        StageRequest::ShowTooltip {
            state: Box::new(StageTooltipState {
                primary: "Fcitx5".to_string(),
                tech_id: Some("fcitx5".to_string()),
                secondary: Some("Active IME".to_string()),
                edge: "left".to_string(),
                anchor_x: 28,
                anchor_y: 420,
                monitor_w: 1920,
                monitor_h: 1080,
            }),
        },
        StageRequest::HideTooltip,
        StageRequest::SetOutputPolicy {
            policy: StageRailOutputPolicy::All,
            primary_output: Some("OUT-A".to_string()),
            focused_output: Some("OUT-B".to_string()),
        },
        StageRequest::Subscribe,
        StageRequest::Shutdown,
    ];
    for req in requests {
        let line = serde_json::to_string(&req).expect("serialize StageRequest");
        let parsed: StageRequest = serde_json::from_str(&line).expect("parse StageRequest");
        assert_eq!(parsed, req);
    }

    let minimal: StageRequest =
        serde_json::from_str(r#"{"type":"load_wallpaper","path":"/a.png"}"#).unwrap();
    assert_eq!(
        minimal,
        StageRequest::LoadWallpaper {
            path: "/a.png".to_string(),
            display: StageDisplayPrefs::default(),
        }
    );

    let legacy_theme: StageRequest =
        serde_json::from_str(r#"{"type":"set_theme","preset_id":"miku_blueprint","dark":true}"#)
            .unwrap();
    assert!(matches!(
        legacy_theme,
        StageRequest::SetTheme { hue_nudge_deg, chroma_scale, .. }
            if hue_nudge_deg == 0.0 && (chroma_scale - 1.0).abs() < 1e-6
    ));

    let eco_state = StageRailState {
        perf_mode: "eco".to_string(),
        ..StageRailState::default()
    }
    .sanitized();
    assert_eq!(eco_state.perf_mode, "eco");

    let responses = vec![
        StageResponse::Pong {
            pid: 1234,
            role: StageRole::Wallpaper,
            bound_render_node: Some("/dev/dri/renderD128".to_string()),
            main_device_matches: true,
            swap_interval: 0,
            active_wallpaper: Some("/a.png".to_string()),
            window_adjacent: true,
            adaptive_fade: 0.0,
            wallpaper_visible: true,
            rail_visible: false,
            rail_style: "floating_islands".to_string(),
            dock_edge: "left".to_string(),
            output_scale_120: 150,
            osd_visible: true,
            tooltip_visible: false,
            output_policy: StageRailOutputPolicy::Focused,
            outputs: vec![StageOutputInfo {
                registry_name: 1,
                connector: Some("OUT-A".to_string()),
                logical_w: 1920,
                logical_h: 1080,
                scale_120: 150,
                refresh_mhz: 160000,
            }],
        },
        StageResponse::Ok {
            message: Some("loaded".to_string()),
        },
        StageResponse::Ok { message: None },
        StageResponse::Subscribed,
        StageResponse::Error {
            message: "invalid format".to_string(),
        },
    ];
    for resp in responses {
        let line = serde_json::to_string(&resp).expect("serialize StageResponse");
        let parsed: StageResponse = serde_json::from_str(&line).expect("parse StageResponse");
        assert_eq!(parsed, resp);
    }

    // Legacy Pong JSON lacking T4 fields must still deserialize cleanly.
    let legacy_pong: StageResponse = serde_json::from_str(
        r#"{"type":"pong","pid":7,"role":"full","bound_render_node":null,"main_device_matches":true,"swap_interval":0,"active_wallpaper":null,"window_adjacent":false,"adaptive_fade":1.0}"#,
    )
    .expect("legacy pong deserialize");
    assert!(matches!(
        legacy_pong,
        StageResponse::Pong {
            osd_visible: false,
            tooltip_visible: false,
            output_policy: StageRailOutputPolicy::Primary,
            ref outputs,
            ..
        } if outputs.is_empty()
    ));

    let events = vec![
        StageEvent::WallpaperLoaded {
            path: "/a.png".to_string(),
            width: 1920,
            height: 1080,
        },
        StageEvent::ColorFieldUpdated {
            path: "/a.png".to_string(),
            seeds_hex: vec!["#39c5bb".to_string(), "#1f2933".to_string()],
            edge_luma_p95_permille: [120, 240, 180, 310],
            mean_luma_permille: 205,
            scene_cut: true,
        },
        StageEvent::AdaptiveFadeChanged {
            window_adjacent: true,
            adaptive_fade: 0.0,
        },
        StageEvent::RailAction {
            action: StageRailAction::FocusWorkspace { idx: 2 },
        },
        StageEvent::RailAction {
            action: StageRailAction::ContextMenuTrayItem {
                item_id: ":1.42/StatusNotifierItem".to_string(),
                x: 1200,
                y: 28,
            },
        },
        StageEvent::RailAction {
            action: StageRailAction::OpenStudioCard {
                tab: "performance-gaming".to_string(),
                card_id: "perf-cockpit".to_string(),
            },
        },
        StageEvent::RailAction {
            action: StageRailAction::OpenCastMenu,
        },
        StageEvent::RailAction {
            action: StageRailAction::ToggleOverview,
        },
        StageEvent::NeedTrayIcon {
            item_id: ":1.42/StatusNotifierItem".to_string(),
            icon_hash: 0xDEAD_BEEF_CAFE_0001,
            target_px: 36,
        },
    ];
    for ev in events {
        let line = serde_json::to_string(&ev).expect("serialize StageEvent");
        let parsed: StageEvent = serde_json::from_str(&line).expect("parse StageEvent");
        assert_eq!(parsed, ev);
    }
}

#[test]
fn rail_state_sanitized_and_rgba_base64_enforce_strict_bounds() {
    let raw = StageRailState {
        rail_style: "INVALID".to_string(),
        dock_edge: "diagonal".to_string(),
        cpu_pct: 250,
        mem_used_label: Some("1234567890\n".to_string()),
        volume_pct: 220,
        clock_primary: "12:34\n\x1b[31m".to_string(),
        workspaces: (0..20)
            .map(|i| StageRailWorkspace {
                id: i as u64,
                idx: i as u8,
                name: None,
                active: i == 0,
                occupied: true,
                column_count: 99,
            })
            .collect(),
        ..StageRailState::default()
    };
    let clean = raw.sanitized();
    assert_eq!(clean.rail_style, "floating_islands");
    assert_eq!(clean.dock_edge, "left");
    assert_eq!(clean.cpu_pct, 100);
    assert_eq!(clean.mem_used_label.as_deref(), Some("12345678"));
    assert_eq!(clean.volume_pct, 150);
    assert_eq!(clean.clock_primary, "12:34 [31m");
    assert_eq!(clean.workspaces.len(), MAX_STAGE_RAIL_WORKSPACES);
    assert_eq!(clean.workspaces[0].idx, 1);
    assert_eq!(clean.workspaces[0].column_count, 12);

    let pixels: Vec<u8> = (0..(4 * 4 * 4)).map(|v| (v * 7) as u8).collect();
    let encoded = encode_rgba_base64(&pixels);
    let decoded = decode_rgba_base64(&encoded, 4, 4).expect("decode 4x4 rgba");
    assert_eq!(decoded, pixels);
    assert!(decode_rgba_base64(&encoded, 0, 4).is_err());
    assert!(decode_rgba_base64(&encoded, MAX_STAGE_TRAY_ICON_PX + 1, 4).is_err());
    assert!(decode_rgba_base64(&encoded, 3, 4).is_err());
    assert!(decode_rgba_base64("!!!bad!!!", 1, 1).is_err());
}

#[test]
fn osd_tooltip_and_output_policy_sanitize_cleanly() {
    let osd = StageOsdState {
        title: format!("Vol\n{}", "A".repeat(80)),
        value_label: Some("123456789012345678901234".to_string()),
        progress: Some(f32::NAN),
        icon_slot: Some("".to_string()),
        swatch_rgb: Some([57, 197, 187]),
        tone: StageOsdTone::Warn,
        bottom_margin_px: 500,
        timeout_ms: 99_999,
    }
    .sanitized();
    assert!(osd.title.chars().count() <= 48);
    assert!(!osd.title.contains('\n'));
    assert!(osd.value_label.as_deref().unwrap().chars().count() <= 18);
    assert_eq!(osd.progress, None);
    assert_eq!(osd.icon_slot, None);
    assert_eq!(osd.bottom_margin_px, 160);
    assert_eq!(osd.timeout_ms, MAX_STAGE_OSD_TIMEOUT_MS);

    let tip = StageTooltipState {
        primary: "Item\x1b".to_string(),
        tech_id: Some("   ".to_string()),
        secondary: Some("Second\nLine".to_string()),
        edge: "DIAGONAL".to_string(),
        anchor_x: -9999,
        anchor_y: 99999,
        monitor_w: 100,
        monitor_h: 100,
    }
    .sanitized();
    assert_eq!(tip.edge, "left");
    assert_eq!(tip.monitor_w, 640);
    assert_eq!(tip.monitor_h, 480);
    assert_eq!(tip.anchor_x, -256);
    assert_eq!(tip.anchor_y, 736);
    assert_eq!(tip.secondary.as_deref(), Some("Second Line"));

    for p in StageRailOutputPolicy::ALL {
        assert_eq!(StageRailOutputPolicy::from_slug(p.as_str()), Some(p));
    }
    assert_eq!(StageRailOutputPolicy::from_slug("invalid"), None);
}

#[test]
fn display_prefs_sanitized_clamps_nan_bounds_and_invalid_hex() {
    let dirty = StageDisplayPrefs {
        fit_mode: StageWallpaperFitMode::Cover,
        align_x: f64::NAN,
        align_y: 9.0,
        zoom: f64::INFINITY,
        bg_color: "not-a-hex".to_string(),
        blur_backdrop: false,
    };
    let clean = dirty.sanitized();
    assert_eq!(clean.align_x, 0.5);
    assert_eq!(clean.align_y, 1.0);
    assert_eq!(clean.zoom, 1.0);
    assert_eq!(clean.bg_color, DEFAULT_STAGE_BG_COLOR);
    assert!(!clean.blur_backdrop);

    let neg = StageDisplayPrefs {
        fit_mode: StageWallpaperFitMode::Center,
        align_x: -3.0,
        align_y: f64::NEG_INFINITY,
        zoom: 0.01,
        bg_color: "AA55FF".to_string(),
        blur_backdrop: true,
    }
    .sanitized();
    assert_eq!(neg.align_x, 0.0);
    assert_eq!(neg.align_y, 0.5);
    assert_eq!(neg.zoom, 0.5);
    assert_eq!(neg.bg_color, "#aa55ff");
    assert!((neg.bg_color_rgb_f32()[0] - (0xAA as f32 / 255.0)).abs() < 1e-5);

    // Reject signed prefixes accepted by `u8::from_str_radix` (e.g. "+1+2+3" / "-1-2-3").
    for bad_hex in ["+1+2+3", "#+1+2+3", "-1-2-3", "#0a0b0z", "12345"] {
        let prefs = StageDisplayPrefs {
            bg_color: bad_hex.to_string(),
            ..StageDisplayPrefs::default()
        }
        .sanitized();
        assert_eq!(
            prefs.bg_color, DEFAULT_STAGE_BG_COLOR,
            "invalid hex '{bad_hex}' must fall back to default"
        );
    }
}

#[test]
fn role_and_fit_mode_slugs_roundtrip() {
    for role in StageRole::ALL {
        assert_eq!(StageRole::from_slug(role.as_str()), Some(role));
    }
    assert_eq!(StageRole::from_slug("invalid"), None);
    assert_eq!(StageRole::default(), StageRole::Full);

    for (idx, mode) in StageWallpaperFitMode::ALL.into_iter().enumerate() {
        assert_eq!(StageWallpaperFitMode::from_slug(mode.as_str()), Some(mode));
        assert_eq!(mode.as_shader_int(), idx as i32);
    }
}

#[test]
fn socket_path_resolution_never_falls_back_to_tmp() {
    let uid = current_uid();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "niridesk-stage-sockres-{}-{stamp}",
        std::process::id()
    ));
    let private_dir = base.join("private");
    let insecure_dir = base.join("insecure");
    fs::create_dir_all(&private_dir).unwrap();
    fs::create_dir_all(&insecure_dir).unwrap();
    fs::set_permissions(&private_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&insecure_dir, fs::Permissions::from_mode(0o755)).unwrap();

    let p1 = resolve_stage_socket_path_from(
        Some(PathBuf::from("/run/user/custom")),
        &private_dir,
        Some(PathBuf::from("/state")),
        Some(PathBuf::from("/home/u")),
        uid,
    )
    .unwrap();
    assert_eq!(p1, PathBuf::from("/run/user/custom/niridesk-stage.sock"));

    let p2 = resolve_stage_socket_path_from(
        None,
        &private_dir,
        Some(PathBuf::from("/state")),
        Some(PathBuf::from("/home/u")),
        uid,
    )
    .unwrap();
    assert_eq!(p2, private_dir.join(DEFAULT_STAGE_SOCKET_FILENAME));

    let p3 = resolve_stage_socket_path_from(
        None,
        &insecure_dir,
        Some(PathBuf::from("/state")),
        Some(PathBuf::from("/home/u")),
        uid,
    )
    .unwrap();
    assert_eq!(
        p3,
        PathBuf::from("/state/niridesk-stage/niridesk-stage.sock")
    );

    let p4 = resolve_stage_socket_path_from(
        None,
        &insecure_dir,
        None,
        Some(PathBuf::from("/home/u")),
        uid,
    )
    .unwrap();
    assert_eq!(
        p4,
        PathBuf::from("/home/u/.local/state/niridesk-stage/niridesk-stage.sock")
    );

    let err = resolve_stage_socket_path_from(None, &insecure_dir, None, None, uid);
    assert!(err.is_err());

    // Relative, traversal (`..`), and control-character env dirs must be rejected.
    for bad in ["relative/dir", "/run/user/../tmp", "/run/user/1000\n"] {
        let p = resolve_stage_socket_path_from(
            Some(PathBuf::from(bad)),
            &private_dir,
            Some(PathBuf::from(bad)),
            Some(PathBuf::from(bad)),
            uid,
        )
        .unwrap();
        assert_eq!(
            p,
            private_dir.join(DEFAULT_STAGE_SOCKET_FILENAME),
            "unsafe runtime dir '{bad}' must be skipped"
        );
    }

    let _ = fs::remove_dir_all(&base);
    let live = default_stage_socket_path();
    assert!(
        !live.starts_with("/tmp"),
        "default_stage_socket_path must never resolve under /tmp: {live:?}"
    );
}

#[test]
fn rail_state_sanitizes_control_order_and_custom_capsules() {
    let raw = StageRailState {
        end_controls_order: vec![
            "notif".into(),
            "bogus".into(),
            "vol".into(),
            "notif".into(),
            "perf".into(),
        ],
        custom_capsules: (0..7)
            .map(|i| StageRailCapsule {
                id: if i == 1 {
                    "".into()
                } else {
                    format!("cap-{i}-very-long-identifier-trimmed")
                },
                text: format!("C{i} 1234567890123456789"),
                active: i % 2 == 0,
                warn: i == 3,
            })
            .collect(),
        ..StageRailState::default()
    };
    let clean = raw.sanitized();
    assert_eq!(
        clean.end_controls_order,
        vec!["notif", "vol", "perf", "net", "bt", "batt"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    );
    assert_eq!(clean.custom_capsules.len(), 3);
    assert!(clean.custom_capsules.iter().all(|c| c.id.len() <= 24));
    assert!(clean.custom_capsules.iter().all(|c| c.text.chars().count() <= 16));
}

#[test]
fn sanitize_label_collapses_whitespace_before_controls_and_strips_bidi() {
    let raw = "  \u{202E}Alpha\r\n\t\x0B\x0C\u{0085}\u{00A0}\u{3000}Beta\x1b\x00\x07\u{2066}!\u{061C}\u{200E}\u{200F}\u{202A}\u{2069}  ";
    assert_eq!(sanitize_label(raw, 64), "Alpha Beta!");
    assert_eq!(sanitize_label("a\x0Bb\x0Cc", 16), "a b c");

    for bidi in [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ] {
        let s = format!("a{bidi}b");
        assert_eq!(sanitize_label(&s, 8), "ab");
    }
    assert_eq!(sanitize_label("\r\n\t\u{0085}\u{202E}\x07", 16), "");
}

#[test]
fn sanitize_label_caps_in_loop_and_trims_trailing_space() {
    assert_eq!(sanitize_label("anything", 0), "");
    assert_eq!(sanitize_label("ab   cd", 3), "ab");
    assert_eq!(sanitize_label("1234567890", 4), "1234");

    // Verify adversarial oversized input is bounded strictly to `max_chars`.
    let huge = format!("hi   {}", "x".repeat(50_000));
    let out = sanitize_label(&huge, 8);
    assert_eq!(out, "hi xxxxx");
    assert_eq!(out.chars().count(), 8);
    assert!(out.capacity() <= 8 * 4);
}
