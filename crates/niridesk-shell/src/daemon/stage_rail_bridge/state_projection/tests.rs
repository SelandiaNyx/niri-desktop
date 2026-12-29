//! Unit tests covering Stage projection sanitization, Bidi/control/whitespace invariants,
//! FNV-1a hashing, telemetry clamping, desktop matching, and slice bounds.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use niridesk_design::{
    MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, Rgb,
};
use niridesk_ipc::PerfMode;
use niridesk_ipc::stage::{
    MAX_STAGE_RAIL_APPS, MAX_STAGE_RAIL_CAPSULES, MAX_STAGE_RAIL_TRAY_ITEMS,
    MAX_STAGE_RAIL_WORKSPACES, StageRequest,
};
use niridesk_sys::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, CpuTelemetry, DesktopAppEntry,
    EvaluatedRailCapsule, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    MprisPlaybackStatus, MprisTrackInfo, NetworkStatus, NetworkTelemetry, NiriCast, NiriCastKind,
    NiriCastTarget, NiriWindow, NiriWindowLayout, NiriWorkspace, SniIconPixmap, SniItemCategory,
    SniItemSnapshot, SniItemStatus, StateStore, SystemTelemetrySnapshot, UserDesktopState,
    WirelessBatteryDevice, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};

use super::hashing::{
    FNV1A_OFFSET_BASIS, compute_app_icon_hash, compute_tray_icon_hash, fnv1a_update,
    is_text_only_tray_item, match_desktop_app_for_stage, preferred_sni_icon_name,
    sni_pixmap_has_visible_pixels,
};
use super::sanitize::{
    clamp_optional_opacity, clamp_percent_u8, is_bidi_or_zero_width, sanitize_projected_id,
    sanitize_projected_text,
};
use super::{build_stage_rail_state, build_stage_set_theme_request, extract_telemetry_metrics};
use crate::state::ShellModel;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const EXTRA_INVISIBLE: [char; 5] = ['\u{00AD}', '\u{2061}', '\u{2062}', '\u{2063}', '\u{2064}'];

const UNICODE_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn make_sni(id: &str) -> SniItemSnapshot {
    SniItemSnapshot {
        registered_id: format!(":1.1/{id}"),
        bus_name: ":1.1".into(),
        object_path: format!("/{id}"),
        interface_name: "org.kde.StatusNotifierItem".into(),
        id: id.into(),
        title: format!("Title {id}"),
        label: None,
        category: SniItemCategory::ApplicationStatus,
        status: SniItemStatus::Active,
        icon_name: String::new(),
        overlay_icon_name: None,
        attention_icon_name: None,
        icon_theme_path: None,
        icon_pixmap: None,
        menu_path: None,
        item_is_menu: false,
        tooltip: None,
        owner_pid: None,
        process_name: None,
    }
}

fn make_desktop(desktop_id: &str, wm_class: Option<&str>, exec_bin: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: desktop_id.into(),
        desktop_path: PathBuf::from(format!("/applications/{desktop_id}")),
        name_en: desktop_id.into(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some("app-icon".into()),
        exec_raw: exec_bin.into(),
        exec_argv: vec![exec_bin.into()],
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: wm_class.map(str::to_string),
        prefers_dgpu: false,
    }
}

fn make_tele(cpu: f32, cpu_temp: Option<f32>, gpu: f32, gpu_temp: Option<f32>, mem: f32) -> SystemTelemetrySnapshot {
    SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: cpu,
            per_core_percent: vec![cpu],
            cur_freq_mhz: 0,
            min_freq_mhz: 0,
            max_freq_mhz: 0,
            scaling_driver: String::new(),
            scaling_governor: String::new(),
            epp: None,
            available_epp: Vec::new(),
            package_temp_c: cpu_temp,
        },
        memory: MemoryTelemetry {
            total_bytes: 0,
            available_bytes: 0,
            used_bytes: 0,
            usage_percent: mem,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus: vec![GpuTelemetry {
            info: GpuDeviceInfo {
                card_name: "card0".into(),
                sysfs_card_path: PathBuf::from("/sys/class/drm/card0"),
                sysfs_device_path: PathBuf::from("/sys/class/drm/card0/device"),
                render_node: None,
                pci_bdf: "0000:00:00.0".into(),
                vendor_id: "0x1002".into(),
                device_id: "0x0000".into(),
                driver: "amdgpu".into(),
                model_name: "test".into(),
                has_connected_display: true,
            },
            runtime_suspended: Some(false),
            busy_percent: gpu,
            engines: GpuEngineUtilization::default(),
            vram_total_bytes: 0,
            vram_used_bytes: 0,
            sysmem_used_bytes: 0,
            act_freq_mhz: 0,
            cur_freq_mhz: 0,
            max_freq_mhz: 0,
            power_profile: None,
            power_watts: None,
            power_cap_watts: None,
            pkg_temp_c: gpu_temp,
            vram_temp_c: None,
            fan_rpm: None,
        }],
        network: NetworkTelemetry {
            interface: None,
            ipv4: None,
            rx_bytes_per_sec: 0,
            tx_bytes_per_sec: 0,
        },
    }
}

fn make_model() -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory store");
    ShellModel::new(true, store, UserDesktopState::default())
}

#[test]
fn sanitize_strips_all_17_bidi_and_5_extra_invisible_chars() {
    for ch in ALL_17_BIDI.into_iter().chain(EXTRA_INVISIBLE) {
        assert!(is_bidi_or_zero_width(ch), "expected {ch:?} to be stripped");
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_projected_text(&wrapped, 16), "ab", "text {ch:?}");
        assert_eq!(sanitize_projected_id(&wrapped, 16), "ab", "id {ch:?}");
        assert_eq!(sanitize_projected_text(&ch.to_string(), 16), "");
        assert_eq!(sanitize_projected_id(&ch.to_string(), 16), "");
    }
    for safe in ['a', ' ', '\n', '中', '🦀', '…', '\u{2065}', '\u{206A}', '\u{FEFE}'] {
        assert!(!is_bidi_or_zero_width(safe), "false positive {safe:?}");
    }
}

#[test]
fn sanitize_handles_all_65_c0_del_c1_controls_whitespace_first() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected_text = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}')
        {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_projected_text(&wrapped, 16), expected_text, "{ch:?}");
        assert_eq!(sanitize_projected_id(&wrapped, 16), "ab", "id {ch:?}");
    }
    assert_eq!(count, 65);
}

#[test]
fn sanitize_collapses_all_18_unicode_non_ascii_whitespace_chars() {
    for ws in UNICODE_NON_ASCII_WS_18 {
        assert!(ws.is_whitespace(), "expected whitespace for {ws:?}");
        assert_eq!(sanitize_projected_text(&format!("{ws}hi{ws}{ws}yo{ws}"), 16), "hi yo");
    }
    assert_eq!(sanitize_projected_text("  Song\n\tTitle\u{202E}\u{200B}!\r\nEnd  ", 32), "Song Title! End");
    // Exact fit, truncation trimming space before ellipsis, and degenerate caps.
    assert_eq!(sanitize_projected_text("hello world", 7), "hello…");
    assert_eq!(sanitize_projected_text("hello w", 7), "hello w");
    assert_eq!(sanitize_projected_text("a b", 2), "a…");
    assert_eq!(sanitize_projected_text("a\u{200B} ", 1), "a");
    assert_eq!(sanitize_projected_text("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_projected_text("🦀", 1), "🦀");
    assert_eq!(sanitize_projected_text("中", 48), "中");
    assert_eq!(sanitize_projected_text("abc", 1), "…");
    assert_eq!(sanitize_projected_text("abc", 0), "");
    assert_eq!(sanitize_projected_text("", 8), "");
    // Identifier sanitizer preserves internal spaces and truncates without ellipsis.
    assert_eq!(sanitize_projected_id(":1.42/\u{2066}steam\u{FEFF}\x07", 64), ":1.42/steam");
    assert_eq!(sanitize_projected_id("a b c", 3), "a b");
    assert_eq!(sanitize_projected_id("abc", 0), "");
    assert_eq!(sanitize_projected_id("", 8), "");
}

#[test]
fn clamp_helpers_guard_non_finite_and_bounds() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(clamp_percent_u8(bad), 0);
        assert_eq!(clamp_optional_opacity(Some(bad)), None);
    }
    assert_eq!(clamp_percent_u8(-10.0), 0);
    assert_eq!(clamp_percent_u8(-0.0), 0);
    assert_eq!(clamp_percent_u8(42.4), 42);
    assert_eq!(clamp_percent_u8(42.5), 43);
    assert_eq!(clamp_percent_u8(150.0), 100);

    assert_eq!(clamp_optional_opacity(None), None);
    assert_eq!(clamp_optional_opacity(Some(0.1)), Some(MIN_OPACITY_OVERRIDE));
    assert_eq!(clamp_optional_opacity(Some(2.0)), Some(MAX_OPACITY_OVERRIDE));
    let mid = (MIN_OPACITY_OVERRIDE + MAX_OPACITY_OVERRIDE) * 0.5;
    assert_eq!(clamp_optional_opacity(Some(mid)), Some(mid));
}

#[test]
fn telemetry_extraction_guards_temp_boundaries_and_net_log_scale() {
    let bad = make_tele(f32::NAN, Some(f32::INFINITY), f32::NAN, Some(999.0), f32::NEG_INFINITY);
    let m = extract_telemetry_metrics(Some(&bad));
    assert_eq!((m.cpu_pct, m.cpu_temp_c, m.gpu_pct, m.gpu_temp_c, m.mem_pct), (0, None, 0, None, 0));
    assert_eq!(m.net_pct, 0);

    let edge_out = make_tele(0.0, Some(-40.0), 0.0, Some(150.0), 0.0);
    let m_out = extract_telemetry_metrics(Some(&edge_out));
    assert_eq!((m_out.cpu_temp_c, m_out.gpu_temp_c), (None, None));

    let mut edge_in = make_tele(12.6, Some(-39.9), 99.6, Some(149.9), 50.0);
    edge_in.network.rx_bytes_per_sec = 1;
    let m_in = extract_telemetry_metrics(Some(&edge_in));
    assert_eq!((m_in.cpu_pct, m_in.cpu_temp_c, m_in.gpu_pct, m_in.gpu_temp_c), (13, Some(-40), 100, Some(150)));
    assert_eq!(m_in.net_pct, 8);

    edge_in.network.tx_bytes_per_sec = u64::MAX;
    assert_eq!(extract_telemetry_metrics(Some(&edge_in)).net_pct, 100);
}

#[test]
fn set_theme_request_clamps_overrides_and_gates_dynamic_palette() {
    let mut model = make_model();
    model.theme.opacity_override = Some(f32::NAN);
    model.user_state.appearance.dynamic_palette_active = false;
    model.user_state.appearance.wallpaper_seed = Some("#39c5bb".into());
    model.user_state.appearance.dynamic_variant = Some("vibrant".into());
    model.user_state.appearance.hue_nudge_deg = Some(999.0);
    model.user_state.appearance.chroma_scale = Some(99.0);
    let StageRequest::SetTheme {
        opacity_override,
        dynamic_seed_hex,
        dynamic_variant,
        hue_nudge_deg,
        chroma_scale,
        ..
    } = build_stage_set_theme_request(&model)
    else {
        panic!("expected StageRequest::SetTheme");
    };
    assert_eq!(opacity_override, None);
    assert_eq!(dynamic_seed_hex, None);
    assert_eq!(dynamic_variant, None);
    assert_eq!(hue_nudge_deg, MAX_HUE_NUDGE_DEG as f32);
    assert_eq!(chroma_scale, MAX_CHROMA_SCALE as f32);

    model.user_state.appearance.dynamic_palette_active = true;
    model.user_state.appearance.hue_nudge_deg = Some(-999.0);
    model.user_state.appearance.chroma_scale = Some(-1.0);
    let StageRequest::SetTheme {
        dynamic_seed_hex,
        dynamic_variant,
        hue_nudge_deg,
        chroma_scale,
        ..
    } = build_stage_set_theme_request(&model)
    else {
        panic!("expected StageRequest::SetTheme");
    };
    assert_eq!(dynamic_seed_hex.as_deref(), Some("#39c5bb"));
    assert_eq!(dynamic_variant.as_deref(), Some("vibrant"));
    assert_eq!(hue_nudge_deg, MIN_HUE_NUDGE_DEG as f32);
    assert_eq!(chroma_scale, MIN_CHROMA_SCALE as f32);
}

#[test]
fn rail_state_enforces_slice_bounds_sanitization_and_workspace_fallback() {
    let mut model = make_model();
    model.snapshot.active_workspace_id = Some(42);
    model.snapshot.running_window_count = 20;
    let empty_ws_state = build_stage_rail_state(&model);
    assert_eq!(empty_ws_state.workspaces.len(), 1);
    assert_eq!(empty_ws_state.workspaces[0].id, 42);
    assert_eq!(empty_ws_state.workspaces[0].column_count, 12);

    model.niri.workspaces = (1..=20)
        .map(|i| NiriWorkspace {
            id: i,
            idx: i as u8,
            name: Some(format!("WS\n{i}\u{202E} long workspace label here")),
            output: None,
            is_urgent: false,
            is_active: i == 1,
            is_focused: i == 1,
            active_window_id: None,
        })
        .collect();
    model.niri.windows = (1..=15)
        .map(|i| {
            (
                i,
                NiriWindow {
                    id: i,
                    title: Some(format!("Win\t{i}\u{202E} {}", "word ".repeat(20))),
                    app_id: Some(format!("org.example.app{i}\u{200B}")),
                    pid: None,
                    workspace_id: Some(1),
                    is_focused: i == 1,
                    is_floating: false,
                    is_urgent: false,
                    layout: NiriWindowLayout::default(),
                    focus_timestamp: None,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    model.mpris = Some(MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.test".into(),
        player_identity: "test".into(),
        title: "Track\nOne\u{202E} very long song name for rail".into(),
        artist: String::new(),
        album: String::new(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        length_us: Some(100_000_000),
        position_us: 50_000_000,
    });
    model.tray_items = (0..12)
        .map(|i| {
            let mut item = make_sni(&format!("item-{i}"));
            item.registered_id = format!(":1.{i}/item");
            item.title = format!("Item\n{i}\u{202E}");
            item.icon_name = "icon".into();
            item
        })
        .collect();
    model.evaluated_rail_capsules = (0..8)
        .map(|i| EvaluatedRailCapsule {
            id: format!("cap-{i}\u{200B}"),
            label: format!("L{i}"),
            text: format!("Cap\n{i}\u{202E} extra text"),
            active: true,
            warn: false,
            tooltip: String::new(),
        })
        .collect();

    let state = build_stage_rail_state(&model);
    assert_eq!(state.workspaces.len(), MAX_STAGE_RAIL_WORKSPACES);
    assert_eq!(state.apps.len(), MAX_STAGE_RAIL_APPS);
    assert_eq!(state.tray_items.len(), MAX_STAGE_RAIL_TRAY_ITEMS);
    assert_eq!(state.tray_total_count, 12);
    assert_eq!(state.custom_capsules.len(), MAX_STAGE_RAIL_CAPSULES);
    assert!(!state.custom_capsules[0].id.contains('\u{200B}'));
    assert!(
        state.workspaces[0]
            .name
            .as_deref()
            .is_some_and(|n| n.starts_with("WS 1 ") && !n.contains('\u{202E}') && n.ends_with('…'))
    );
    assert!(
        state.apps[0].title.starts_with("Win 1 ")
            && !state.apps[0].title.contains('\u{202E}')
            && state.apps[0].title.ends_with('…')
    );
    assert!(!state.apps[0].app_id.contains('\u{200B}'));
    assert!(
        state
            .media_label
            .as_deref()
            .is_some_and(|m| m.starts_with("Track One ") && !m.contains('\u{202E}') && m.ends_with('…'))
    );
}

#[test]
fn rail_state_projects_media_edge_cases_app_grouping_and_scalar_clamps() {
    let mut model = make_model();
    model.snapshot.audio_volume_percent = 250;
    model.snapshot.unread_notifications = 5000;
    model.snapshot.brightness_percent = 140;
    model.brightness_available = false;
    model.snapshot.rail_show_telemetry = false;
    model.telemetry = Some(make_tele(88.0, Some(77.0), 66.0, Some(55.0), 44.0));
    model.wireless_batteries.devices = vec![
        WirelessBatteryDevice {
            id: "a".into(),
            name: "A".into(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::UPower,
            percent: None,
            charging_state: WirelessChargingState::Unknown,
            level: None,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        },
        WirelessBatteryDevice {
            id: "b".into(),
            name: "B".into(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::UPower,
            percent: Some(120),
            charging_state: WirelessChargingState::Discharging,
            level: None,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        },
    ];
    model.network_status = Some(NetworkStatus {
        nm_state: 70,
        connected: false,
        connectivity: 1,
        primary_connection_type: "802-11-wireless".into(),
        wifi_enabled: true,
        wifi_hardware_enabled: true,
        active_ssid: None,
        vpn_active: false,
        active_vpn_names: Vec::new(),
    });
    model.bluetooth.adapter = Some(BluetoothAdapterInfo {
        object_path: "/org/bluez/hci0".into(),
        address: "00:11:22:33:44:55".into(),
        alias: "hci0".into(),
        powered: true,
        discovering: false,
    });
    model.bluetooth.devices = vec![BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_1".into(),
        address: "AA:BB:CC:DD:EE:FF".into(),
        name: "Headphones".into(),
        icon: "audio-headphones".into(),
        paired: true,
        trusted: true,
        connected: true,
        battery_percent: Some(80),
    }];

    // Grouped windows: same app_id with different casing merges; focused window wins metadata.
    for i in 1..=14 {
        model.niri.windows.insert(
            i,
            NiriWindow {
                id: i,
                title: Some(if i == 10 { "Focused".into() } else { format!("W{i}") }),
                app_id: Some(if i % 2 == 0 { "Firefox".into() } else { "firefox".into() }),
                pid: None,
                workspace_id: Some(1),
                is_focused: i == 10,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout::default(),
                focus_timestamp: None,
            },
        );
    }

    // Media edge: blank/Bidi title should fall back to player_identity, and i64::MAX position
    // saturates to 1000.
    model.mpris = Some(MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.mpv".into(),
        player_identity: "MPV\u{202E}".into(),
        title: " \u{200B} ".into(),
        artist: String::new(),
        album: String::new(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        length_us: Some(10_000_000),
        position_us: i64::MAX,
    });
    model.mpris_synced_at = Some(Instant::now());

    // 260 casts saturate `active_cast_count` at u8::MAX.
    model.niri.casts = (0..260)
        .map(|i| {
            (
                i,
                NiriCast {
                    stream_id: i,
                    session_id: i,
                    kind: NiriCastKind::PipeWire,
                    target: NiriCastTarget::Nothing {},
                    is_dynamic_target: i == 0,
                    is_active: true,
                    pid: None,
                    pw_node_id: None,
                },
            )
        })
        .collect();

    let s = build_stage_rail_state(&model);
    assert_eq!(s.volume_pct, 150);
    assert_eq!(s.unread_notifications, 999);
    assert_eq!(s.brightness_pct, None);
    assert_eq!(s.wireless_battery_pct, Some(100));
    assert!(!s.net_connected && s.net_wifi && s.bt_enabled && s.bt_connected);
    assert_eq!((s.cpu_pct, s.gpu_pct, s.mem_pct, s.net_label), (0, 0, 0, None));
    assert_eq!(s.apps.len(), 1);
    assert_eq!(s.apps[0].window_count, 12);
    assert_eq!(s.apps[0].window_id, 10);
    assert_eq!(s.apps[0].title, "Focused");
    // Bidi/zero-width-only title must sanitize BEFORE checking emptiness so it falls back to `player_identity`.
    assert_eq!(s.media_label.as_deref(), Some("MPV"));
    assert_eq!(s.media_progress_permille, Some(1000));
    // `build_stage_rail_state` saturates at `u8::MAX`, then `.sanitized()` caps `active_cast_count` to 99.
    assert_eq!(s.active_cast_count, 99);
    assert!(s.active_cast_dynamic);
    assert_eq!(s.active_cast_label.as_deref(), Some("DYN 260"));

    // ASCII-whitespace, control, Bidi, and extra-invisible-only titles all fall back cleanly.
    for empty_title in ["   \t\n  ", "\u{202E}\u{2066}\x07\x1b", "\u{00AD}\u{2061}\u{FEFF}"] {
        model.mpris.as_mut().expect("mpris").title = empty_title.into();
        assert_eq!(build_stage_rail_state(&model).media_label.as_deref(), Some("MPV"));
    }
    model.mpris.as_mut().expect("mpris").player_identity = "\u{200B}\x07".into();
    assert_eq!(build_stage_rail_state(&model).media_label, None);

    model.brightness_available = true;
    model.mpris.as_mut().expect("mpris").length_us = Some(0);
    model.niri.casts.retain(|&id, _| id == 0);
    model.niri.casts.get_mut(&0).expect("cast 0").is_dynamic_target = false;
    model.snapshot.perf_mode = PerfMode::Gaming;
    let s2 = build_stage_rail_state(&model);
    assert_eq!(s2.brightness_pct, Some(100));
    assert_eq!(s2.media_progress_permille, None);
    assert_eq!(s2.active_cast_label.as_deref(), Some("CAST"));
    assert_eq!(s2.perf_mode, "gaming");
}

#[test]
fn hashing_sni_selection_and_desktop_matching_cover_boundaries() {
    // Standard FNV-1a 64-bit vectors.
    assert_eq!(fnv1a_update(FNV1A_OFFSET_BASIS, b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a_update(FNV1A_OFFSET_BASIS, b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a_update(FNV1A_OFFSET_BASIS, b"foobar"), 0x8594_4171_f739_67e8);

    // Alpha visibility threshold: 8 hidden, 9 visible; trailing incomplete bytes ignored.
    assert!(!sni_pixmap_has_visible_pixels(&[]));
    assert!(!sni_pixmap_has_visible_pixels(&[255, 255, 255]));
    assert!(!sni_pixmap_has_visible_pixels(&[255, 255, 255, 8]));
    assert!(sni_pixmap_has_visible_pixels(&[0, 0, 0, 9]));

    let mut item = make_sni("ime");
    item.label = Some(" 中 ".into());
    assert!(is_text_only_tray_item(&item));
    item.label = Some("1234".into());
    assert!(!is_text_only_tray_item(&item));
    item.label = Some("中".into());
    item.icon_name = "  fcitx  ".into();
    assert_eq!(preferred_sni_icon_name(&item), "fcitx");
    assert!(!is_text_only_tray_item(&item));
    item.status = SniItemStatus::NeedsAttention;
    item.attention_icon_name = Some("  alert-icon  ".into());
    assert_eq!(preferred_sni_icon_name(&item), "alert-icon");
    item.attention_icon_name = Some(String::new());
    assert_eq!(preferred_sni_icon_name(&item), "fcitx");

    item.icon_name.clear();
    item.attention_icon_name = None;
    item.icon_pixmap = Some(SniIconPixmap {
        width: 1,
        height: 1,
        rgba8: vec![0, 0, 0, 9],
        cairo_bgra8_premultiplied: vec![0, 0, 0, 9],
    });
    assert!(!is_text_only_tray_item(&item));
    assert_ne!(compute_tray_icon_hash(&item), 0);

    // App icon hash is case-insensitive on app_id and changes with fallback ink.
    let h_a = compute_app_icon_hash("Firefox", None, Rgb { r: 1, g: 2, b: 3 });
    let h_b = compute_app_icon_hash("firefox", None, Rgb { r: 1, g: 2, b: 3 });
    let h_c = compute_app_icon_hash("firefox", None, Rgb { r: 4, g: 5, b: 6 });
    assert_eq!(h_a, h_b);
    assert_ne!(h_a, h_c);

    // Desktop matching priority: exact stem / StartupWMClass > last segment > exec basename.
    let apps = vec![
        make_desktop("foo.desktop", None, "/usr/bin/other"),
        make_desktop("org.example.foo.desktop", Some("CustomWM"), "/usr/bin/foo-bin"),
        make_desktop("runner.desktop", None, "/usr/bin/mytool"),
    ];
    assert!(match_desktop_app_for_stage("   ", &apps).is_none());
    assert_eq!(
        match_desktop_app_for_stage("org.example.foo", &apps).map(|a| a.desktop_id.as_str()),
        Some("org.example.foo.desktop")
    );
    assert_eq!(
        match_desktop_app_for_stage("customwm", &apps).map(|a| a.desktop_id.as_str()),
        Some("org.example.foo.desktop")
    );
    assert_eq!(
        match_desktop_app_for_stage("org.other.foo", &apps).map(|a| a.desktop_id.as_str()),
        Some("foo.desktop")
    );
    assert_eq!(
        match_desktop_app_for_stage("com.vendor.mytool", &apps).map(|a| a.desktop_id.as_str()),
        Some("runner.desktop")
    );
}
