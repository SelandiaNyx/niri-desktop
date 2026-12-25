//! Unit tests covering Stage projection sanitization, finite-float clamping, and slice bounds.

use std::collections::HashMap;
use std::path::PathBuf;

use niridesk_design::{
    MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_OPACITY_OVERRIDE,
};
use niridesk_ipc::stage::{
    MAX_STAGE_RAIL_APPS, MAX_STAGE_RAIL_CAPSULES, MAX_STAGE_RAIL_TRAY_ITEMS,
    MAX_STAGE_RAIL_WORKSPACES, StageRequest,
};
use niridesk_sys::{
    CpuTelemetry, EvaluatedRailCapsule, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry,
    MemoryTelemetry, MprisPlaybackStatus, MprisTrackInfo, NetworkTelemetry, NiriWindow,
    NiriWindowLayout, NiriWorkspace, SniItemCategory, SniItemSnapshot, SniItemStatus, StateStore,
    SystemTelemetrySnapshot, UserDesktopState,
};

use super::sanitize::{clamp_optional_opacity, sanitize_projected_id, sanitize_projected_text};
use super::{build_stage_rail_state, build_stage_set_theme_request, extract_telemetry_metrics};
use crate::state::ShellModel;

#[test]
fn sanitize_projected_text_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    // Whitespace (`\n`, `\t`, `\r`) must collapse into a single space BEFORE `is_control()`.
    assert_eq!(
        sanitize_projected_text("  Song\n\tTitle\u{202E}\u{200B}!\r\nEnd  ", 32),
        "Song Title! End"
    );
    // Trailing space immediately before the cut must be trimmed before `'…'`.
    let cut = sanitize_projected_text("hello world", 7);
    assert_eq!(cut, "hello…");
    assert!(cut.chars().count() <= 7);

    // Exact fit produces no ellipsis; degenerate caps stay bounded.
    assert_eq!(sanitize_projected_text("hello w", 7), "hello w");
    assert_eq!(sanitize_projected_text("中", 48), "中");
    assert_eq!(sanitize_projected_text("abc", 1), "…");
    assert_eq!(sanitize_projected_text("abc", 0), "");

    // Identifier sanitizer strips bidi/control without altering internal spaces or adding `'…'`.
    assert_eq!(
        sanitize_projected_id(":1.42/\u{2066}steam\u{FEFF}\x07", 64),
        ":1.42/steam"
    );
    assert_eq!(clamp_optional_opacity(Some(f32::NAN)), None);
    assert_eq!(
        clamp_optional_opacity(Some(0.1)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(
        clamp_optional_opacity(Some(2.0)),
        Some(MAX_OPACITY_OVERRIDE)
    );
}

#[test]
fn projection_clamps_non_finite_floats_and_enforces_sanitized_slice_bounds() {
    let bad_tele = SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: f32::NAN,
            per_core_percent: vec![f32::INFINITY],
            cur_freq_mhz: 0,
            min_freq_mhz: 0,
            max_freq_mhz: 0,
            scaling_driver: String::new(),
            scaling_governor: String::new(),
            epp: None,
            available_epp: Vec::new(),
            package_temp_c: Some(f32::INFINITY),
        },
        memory: MemoryTelemetry {
            total_bytes: 0,
            available_bytes: 0,
            used_bytes: 0,
            usage_percent: f32::NEG_INFINITY,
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
            runtime_suspended: false,
            busy_percent: f32::NAN,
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
            pkg_temp_c: Some(999.0),
            vram_temp_c: None,
            fan_rpm: None,
        }],
        network: NetworkTelemetry {
            interface: None,
            ipv4: None,
            rx_bytes_per_sec: 0,
            tx_bytes_per_sec: 0,
        },
    };
    let extracted = extract_telemetry_metrics(Some(&bad_tele));
    assert_eq!(extracted.cpu_pct, 0);
    assert_eq!(extracted.cpu_temp_c, None);
    assert_eq!(extracted.gpu_pct, 0);
    assert_eq!(extracted.gpu_temp_c, None);
    assert_eq!(extracted.mem_pct, 0);

    let store = StateStore::open_in_memory().expect("in-memory store");
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.theme.opacity_override = Some(f32::NAN);
    model.user_state.appearance.hue_nudge_deg = Some(999.0);
    model.user_state.appearance.chroma_scale = Some(99.0);
    let StageRequest::SetTheme {
        opacity_override,
        hue_nudge_deg,
        chroma_scale,
        ..
    } = build_stage_set_theme_request(&model)
    else {
        panic!("expected StageRequest::SetTheme");
    };
    assert_eq!(opacity_override, None);
    assert_eq!(hue_nudge_deg, MAX_HUE_NUDGE_DEG as f32);
    assert_eq!(chroma_scale, MAX_CHROMA_SCALE as f32);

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
        .map(|i| SniItemSnapshot {
            registered_id: format!(":1.{i}/item"),
            bus_name: format!(":1.{i}"),
            object_path: "/Item".into(),
            interface_name: "org.kde.StatusNotifierItem".into(),
            id: format!("item-{i}"),
            title: format!("Item\n{i}\u{202E}"),
            label: None,
            category: SniItemCategory::ApplicationStatus,
            status: SniItemStatus::Active,
            icon_name: "icon".into(),
            overlay_icon_name: None,
            attention_icon_name: None,
            icon_theme_path: None,
            icon_pixmap: None,
            menu_path: None,
            item_is_menu: false,
            tooltip: None,
            owner_pid: None,
            process_name: None,
        })
        .collect();
    model.evaluated_rail_capsules = (0..8)
        .map(|i| EvaluatedRailCapsule {
            id: format!("cap-{i}"),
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
    assert_eq!(state.custom_capsules.len(), MAX_STAGE_RAIL_CAPSULES);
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
            .is_some_and(|m| m.starts_with("Track One ")
                && !m.contains('\u{202E}')
                && m.ends_with('…'))
    );
}
