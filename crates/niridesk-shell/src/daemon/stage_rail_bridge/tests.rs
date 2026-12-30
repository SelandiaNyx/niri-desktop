//! Unit tests covering Stage rail hashing, icon resize, residence policy, and state projection.

use std::collections::HashSet;
use std::time::Duration;

use niridesk_design::StageUiResidencePolicy;
use niridesk_design::telemetry_policy::NET_ACTIVE_BPS;
use niridesk_ipc::stage::MAX_STAGE_RAIL_TRAY_ITEMS;
use niridesk_sys::{
    CpuTelemetry, MemoryTelemetry, MprisPlaybackStatus, MprisTrackInfo, NetworkTelemetry,
    SniIconPixmap, SniItemCategory, SniItemSnapshot, SniItemStatus, StateStore,
    SystemTelemetrySnapshot, UserDesktopState, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};

use super::coordinator_and_actions::env_flag_enabled;
use super::icon_raster::build_ui_icon_specs;
use super::state_projection::extract_telemetry_metrics;
use super::*;
use crate::state::ShellModel;

fn sample_sni_item(id: &str, icon_name: &str, label: Option<&str>) -> SniItemSnapshot {
    SniItemSnapshot {
        registered_id: format!(":1.42/{id}"),
        bus_name: ":1.42".to_string(),
        object_path: format!("/{id}"),
        interface_name: "org.kde.StatusNotifierItem".to_string(),
        id: id.to_string(),
        title: format!("{id} Title"),
        label: label.map(str::to_string),
        category: SniItemCategory::ApplicationStatus,
        status: SniItemStatus::Active,
        icon_name: icon_name.to_string(),
        overlay_icon_name: None,
        attention_icon_name: None,
        icon_theme_path: None,
        icon_pixmap: None,
        menu_path: Some("/MenuBar".to_string()),
        item_is_menu: false,
        tooltip: None,
        owner_pid: None,
        process_name: None,
    }
}

#[test]
fn tray_icon_hash_is_deterministic_non_zero_and_sensitive_to_every_visual_field() {
    let mut a = sample_sni_item("fcitx", "fcitx-kbd", None);
    let h1 = compute_tray_icon_hash(&a);
    assert_ne!(h1, 0);
    assert_eq!(h1, compute_tray_icon_hash(&a));

    // Changing icon name (e.g. IME switching EN <-> ZH) must change hash.
    a.icon_name = "fcitx-pinyin".to_string();
    let h2 = compute_tray_icon_hash(&a);
    assert_ne!(h1, h2);

    // Changing status and attention icon when NeedsAttention must change hash.
    a.status = SniItemStatus::NeedsAttention;
    let h3 = compute_tray_icon_hash(&a);
    assert_ne!(h2, h3);
    a.attention_icon_name = Some("fcitx-alert".to_string());
    let h4 = compute_tray_icon_hash(&a);
    assert_ne!(h3, h4);

    // Changing theme path must change hash.
    a.icon_theme_path = Some("/icons/custom".to_string());
    let h5 = compute_tray_icon_hash(&a);
    assert_ne!(h4, h5);

    // Adding pixmap and changing its bytes or dimensions must change hash.
    a.icon_pixmap = Some(SniIconPixmap {
        width: 2,
        height: 2,
        rgba8: vec![255; 16],
        cairo_bgra8_premultiplied: vec![255; 16],
    });
    let h6 = compute_tray_icon_hash(&a);
    assert_ne!(h5, h6);
    a.icon_pixmap.as_mut().expect("pixmap").rgba8[0] = 128;
    let h7 = compute_tray_icon_hash(&a);
    assert_ne!(h6, h7);
    a.icon_pixmap.as_mut().expect("pixmap").width = 4;
    let h8 = compute_tray_icon_hash(&a);
    assert_ne!(h7, h8);

    // Changing inline label must change hash.
    a.label = Some("中".to_string());
    assert_ne!(h8, compute_tray_icon_hash(&a));
}

#[test]
fn build_stage_rail_state_is_metadata_only_and_handles_text_only_and_overflow_tray() {
    let store = StateStore::open_in_memory().expect("in-memory store");
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    let mut menu_only = sample_sni_item("menu_only", "menu-icon", None);
    menu_only.menu_path = None;
    menu_only.item_is_menu = true;

    model.tray_items = vec![
        sample_sni_item("fcitx_text", "", Some("中")),
        sample_sni_item("steam", "steam", None),
        menu_only,
        SniItemSnapshot {
            status: SniItemStatus::Passive,
            ..sample_sni_item("hidden_passive", "hidden", None)
        },
    ];
    for i in 0..MAX_STAGE_RAIL_TRAY_ITEMS {
        model
            .tray_items
            .push(sample_sni_item(&format!("extra-{i}"), "extra", None));
    }

    let state = build_stage_rail_state(model.prepare_test_tray());
    assert!(state.rail_visible);
    assert_eq!(state.tray_total_count, (3 + MAX_STAGE_RAIL_TRAY_ITEMS) as u16);
    assert_eq!(state.tray_items.len(), MAX_STAGE_RAIL_TRAY_ITEMS);
    assert_eq!(state.tray_items[0].label, "中");
    assert_eq!(state.tray_items[0].icon_hash, 0);
    assert_ne!(state.tray_items[1].icon_hash, 0);
    assert!(state.tray_items[1].has_menu);
    assert!(state.tray_items[2].has_menu);
    assert!(state.ui_icon_hash("telem_cpu").is_some());
    assert!(state.ui_icon_hash("telem_gpu").is_some());
    assert!(state.ui_icon_hash("telem_mem").is_some());
    assert_eq!(build_ui_icon_specs(&model).len(), 11);
}

#[test]
fn extract_telemetry_metrics_populates_mem_used_and_net_activity_flags() {
    let none_metrics = extract_telemetry_metrics(None);
    assert_eq!(none_metrics.mem_used_label, None);
    assert_eq!(none_metrics.net_label.as_deref(), Some("0K"));
    assert_eq!(none_metrics.net_rx_label.as_deref(), Some("0K"));
    assert_eq!(none_metrics.net_tx_label.as_deref(), Some("0K"));
    assert!(!none_metrics.net_rx_active);
    assert!(!none_metrics.net_tx_active);

    let snap = SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: 25.0,
            per_core_percent: vec![25.0],
            cur_freq_mhz: 3200,
            min_freq_mhz: 800,
            max_freq_mhz: 4800,
            scaling_driver: "amd-pstate".into(),
            scaling_governor: "powersave".into(),
            epp: None,
            available_epp: Vec::new(),
            package_temp_c: Some(55.0),
        },
        memory: MemoryTelemetry {
            total_bytes: 16 * 1024 * 1024 * 1024,
            available_bytes: 6 * 1024 * 1024 * 1024,
            used_bytes: (9.6 * 1024.0 * 1024.0 * 1024.0) as u64,
            usage_percent: 60.0,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus: Vec::new(),
        network: NetworkTelemetry {
            interface: Some("wlan0".into()),
            ipv4: Some("192.168.1.50".into()),
            rx_bytes_per_sec: NET_ACTIVE_BPS,
            tx_bytes_per_sec: NET_ACTIVE_BPS - 1,
        },
    };
    let metrics = extract_telemetry_metrics(Some(&snap));
    assert_eq!(metrics.mem_used_label.as_deref(), Some("9.6G"));
    assert!(metrics.net_rx_active);
    assert!(!metrics.net_tx_active);
}

#[test]
fn bilinear_rgba8_resize_preserves_aspect_ratio_and_bounds() {
    // 4x2 solid cyan rectangle -> resized into 8x8 canvas centers into 8x4 band.
    let mut src = Vec::with_capacity(4 * 2 * 4);
    for _ in 0..8 {
        src.extend_from_slice(&[57, 197, 187, 255]);
    }
    let dst = resize_rgba8_bilinear(&src, 4, 2, 8, 8).expect("resize ok");
    assert_eq!(dst.len(), 8 * 8 * 4);
    assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
    let center = (4 * 8 + 4) * 4;
    assert_eq!(&dst[center..center + 4], &[57, 197, 187, 255]);

    // 2x4 solid white rectangle -> pillarboxed into 4x8 center inside 8x8 canvas.
    let tall = vec![255_u8; 2 * 4 * 4];
    let dst_tall = resize_rgba8_bilinear(&tall, 2, 4, 8, 8).expect("tall resize ok");
    assert_eq!(&dst_tall[0..4], &[0, 0, 0, 0]);
    assert_eq!(&dst_tall[center..center + 4], &[255, 255, 255, 255]);

    // 2x1 black -> white resized to 4x2 (exact 2x aspect match) produces a monotonic ramp.
    let grad = [0, 0, 0, 255, 255, 255, 255, 255];
    let dst_grad = resize_rgba8_bilinear(&grad, 2, 1, 4, 2).expect("grad ok");
    let lum: Vec<u8> = dst_grad[..16].as_chunks::<4>().0.iter().map(|px| px[0]).collect();
    assert!(lum.windows(2).all(|w| w[0] < w[1]), "expected ramp: {lum:?}");

    // 1x1 -> 4x4 fills every pixel uniformly.
    let one = [10, 20, 30, 200];
    let dst_one = resize_rgba8_bilinear(&one, 1, 1, 4, 4).expect("1x1 ok");
    assert!(dst_one.as_chunks::<4>().0.iter().all(|px| *px == one));
}

#[test]
fn bilinear_rgba8_resize_rejects_zero_dims_short_buffers_and_overflow() {
    let buf = [1_u8; 16];
    assert!(resize_rgba8_bilinear(&buf, 0, 2, 4, 4).is_none());
    assert!(resize_rgba8_bilinear(&buf, 2, 0, 4, 4).is_none());
    assert!(resize_rgba8_bilinear(&buf, 2, 2, 0, 4).is_none());
    assert!(resize_rgba8_bilinear(&buf, 2, 2, 4, 0).is_none());
    assert!(resize_rgba8_bilinear(&buf[..15], 2, 2, 4, 4).is_none());
    assert!(resize_rgba8_bilinear(&buf, u32::MAX, u32::MAX, 4, 4).is_none());
    // Oversized source slice succeeds using the prefix expected bytes.
    let oversized = [9_u8; 20];
    assert!(resize_rgba8_bilinear(&oversized, 2, 2, 2, 2).is_some());
}

#[test]
fn residence_policy_controls_overlay_unrealize_and_retire_delays() {
    let hot_surfaces = [
        "niridesk-omniray",
        "niridesk-deck",
        "niridesk-notifications",
        "niridesk-ai",
    ];
    for key in hot_surfaces {
        assert!(should_unrealize_overlay_on_retire(StageUiResidencePolicy::BalancedResident, key));
        assert!(should_unrealize_overlay_on_retire(StageUiResidencePolicy::EcoOnDemand, key));
        assert!(!should_unrealize_overlay_on_retire(StageUiResidencePolicy::UltraLowLatency, key));
    }
    for rare in ["niridesk-polkit", "niridesk-power", "niridesk-unknown"] {
        assert!(should_unrealize_overlay_on_retire(StageUiResidencePolicy::UltraLowLatency, rare));
        assert!(should_unrealize_overlay_on_retire(StageUiResidencePolicy::BalancedResident, rare));
        assert!(should_unrealize_overlay_on_retire(StageUiResidencePolicy::EcoOnDemand, rare));
    }
    assert_eq!(
        overlay_retire_unrealize_delay(StageUiResidencePolicy::EcoOnDemand),
        Duration::from_millis(120)
    );
    assert_eq!(
        overlay_retire_unrealize_delay(StageUiResidencePolicy::BalancedResident),
        Duration::from_millis(350)
    );
    assert_eq!(
        overlay_retire_unrealize_delay(StageUiResidencePolicy::UltraLowLatency),
        Duration::from_millis(350)
    );
}

#[test]
fn build_ui_icon_specs_emits_strictly_unique_slots_when_all_optional_indicators_are_active() {
    crate::run_on_gtk_test_thread(|| {
        let store = StateStore::open_in_memory().expect("in-memory store");
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_show_telemetry = true;
        model.snapshot.mic_muted = true;
        model.snapshot.idle_inhibited = true;
        model.wireless_batteries.devices = vec![WirelessBatteryDevice {
            id: "mouse-1".to_string(),
            name: "Gaming Mouse".to_string(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::UPower,
            percent: Some(42),
            charging_state: WirelessChargingState::Discharging,
            level: None,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        }];
        model.mpris = Some(MprisTrackInfo {
            bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
            player_identity: "mpv".to_string(),
            title: "Test Track".to_string(),
            artist: "Test Artist".to_string(),
            album: String::new(),
            art_url: None,
            status: MprisPlaybackStatus::Playing,
            length_us: Some(180_000_000),
            position_us: 30_000_000,
        });

        let specs = build_ui_icon_specs(&model);
        let mut seen = HashSet::new();
        for spec in &specs {
            assert!(
                seen.insert(spec.slot),
                "duplicate UI icon slot emitted: {}",
                spec.slot
            );
        }
        assert!(seen.contains("batt"));
        assert!(seen.contains("media"));
        assert!(seen.contains("mic_muted"));
        assert!(seen.contains("awake"));
        assert_eq!(specs.iter().filter(|s| s.slot == "telem_cpu").count(), 1);
        assert_eq!(specs.iter().filter(|s| s.slot == "telem_gpu").count(), 1);
        assert_eq!(specs.iter().filter(|s| s.slot == "telem_mem").count(), 1);
    });
}

#[test]
fn env_flag_enabled_parses_disable_stage_overlay_toggles_cleanly() {
    for truthy in [
        "1",
        " 1 ",
        "\t1\n",
        "1\r\n",
        "\u{00A0}1\u{00A0}",
        "true",
        "True",
        "tRuE",
        " TRUE ",
    ] {
        assert!(env_flag_enabled(Some(truthy)), "expected true for {truthy:?}");
    }
    for falsy in [
        "0", "false", "FALSE", "yes", "on", "2", "11", "truee", "enabled", "", "   ",
    ] {
        assert!(!env_flag_enabled(Some(falsy)), "expected false for {falsy:?}");
    }
    assert!(!env_flag_enabled(None));
}

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_ASCII_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_control_chars() -> Vec<char> {
    (0x00u32..=0x1Fu32)
        .chain(0x7Fu32..=0x9Fu32)
        .filter_map(char::from_u32)
        .collect()
}

fn sample_desktop_app(
    desktop_id: &str,
    wm_class: Option<&str>,
    exec_bin: &str,
) -> niridesk_sys::DesktopAppEntry {
    niridesk_sys::DesktopAppEntry {
        desktop_id: desktop_id.to_string(),
        desktop_path: std::path::PathBuf::from(format!("/applications/{desktop_id}")),
        name_en: desktop_id.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: exec_bin.to_string(),
        exec_argv: vec![exec_bin.to_string()],
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: wm_class.map(str::to_string),
        prefers_dgpu: false,
    }
}

#[test]
fn tray_icon_hash_handles_attention_fallback_trimming_and_passive_status() {
    let mut item = sample_sni_item("notify", "bell", None);
    let h_active = compute_tray_icon_hash(&item);

    item.status = SniItemStatus::Passive;
    let h_passive = compute_tray_icon_hash(&item);
    assert_ne!(h_active, h_passive);
    assert_ne!(h_passive, 0);

    item.status = SniItemStatus::NeedsAttention;
    item.attention_icon_name = None;
    let h_attn_none = compute_tray_icon_hash(&item);
    assert_ne!(h_active, h_attn_none);
    assert_ne!(h_passive, h_attn_none);

    // Empty attention icon falls back to `icon_name`, matching `None`.
    item.attention_icon_name = Some(String::new());
    assert_eq!(compute_tray_icon_hash(&item), h_attn_none);

    // Surrounding whitespace on icon name / attention icon is trimmed identically.
    item.icon_name = "  bell \t ".to_string();
    assert_eq!(compute_tray_icon_hash(&item), h_attn_none);
    item.attention_icon_name = Some("  alert-icon  ".to_string());
    let h_attn_trimmed = compute_tray_icon_hash(&item);
    item.attention_icon_name = Some("alert-icon".to_string());
    assert_eq!(compute_tray_icon_hash(&item), h_attn_trimmed);
    assert_ne!(h_attn_trimmed, h_attn_none);
}

#[test]
fn extract_telemetry_metrics_guards_non_finite_temp_and_net_boundaries() {
    let base_snap = |cpu_pct: f32, cpu_temp: Option<f32>, mem_pct: f32, rx: u64, tx: u64| {
        SystemTelemetrySnapshot {
            cpu: CpuTelemetry {
                usage_percent: cpu_pct,
                per_core_percent: vec![cpu_pct],
                cur_freq_mhz: 2400,
                min_freq_mhz: 800,
                max_freq_mhz: 4800,
                scaling_driver: "amd-pstate".into(),
                scaling_governor: "powersave".into(),
                epp: None,
                available_epp: Vec::new(),
                package_temp_c: cpu_temp,
            },
            memory: MemoryTelemetry {
                total_bytes: 16 * 1024 * 1024 * 1024,
                available_bytes: 8 * 1024 * 1024 * 1024,
                used_bytes: 8 * 1024 * 1024 * 1024,
                usage_percent: mem_pct,
                swap_total_bytes: 0,
                swap_free_bytes: 0,
                swap_used_bytes: 0,
                swap_usage_percent: 0.0,
            },
            disks: Vec::new(),
            nvme_temps: Vec::new(),
            gpus: Vec::new(),
            network: NetworkTelemetry {
                interface: Some("eth0".into()),
                ipv4: None,
                rx_bytes_per_sec: rx,
                tx_bytes_per_sec: tx,
            },
        }
    };

    // NaN / +/-inf / out-of-range percentages & temperatures degrade safely without panics.
    let m_nan = extract_telemetry_metrics(Some(&base_snap(f32::NAN, Some(f32::NAN), f32::INFINITY, 0, 0)));
    assert_eq!(m_nan.cpu_pct, 0);
    assert_eq!(m_nan.cpu_temp_c, None);
    assert_eq!(m_nan.mem_pct, 0);
    assert_eq!(m_nan.net_pct, 0);

    let m_inf = extract_telemetry_metrics(Some(&base_snap(
        f32::NEG_INFINITY,
        Some(f32::INFINITY),
        142.7,
        1,
        0,
    )));
    assert_eq!(m_inf.cpu_pct, 0);
    assert_eq!(m_inf.cpu_temp_c, None);
    assert_eq!(m_inf.mem_pct, 100);
    assert_eq!(m_inf.net_pct, 8);

    // Exact temperature bounds: (-40.0, 150.0) open interval.
    assert_eq!(extract_telemetry_metrics(Some(&base_snap(0.0, Some(-40.0), 0.0, 0, 0))).cpu_temp_c, None);
    assert_eq!(extract_telemetry_metrics(Some(&base_snap(0.0, Some(-39.6), 0.0, 0, 0))).cpu_temp_c, Some(-40));
    assert_eq!(extract_telemetry_metrics(Some(&base_snap(0.0, Some(149.4), 0.0, 0, 0))).cpu_temp_c, Some(149));
    assert_eq!(extract_telemetry_metrics(Some(&base_snap(0.0, Some(150.0), 0.0, 0, 0))).cpu_temp_c, None);

    // u64::MAX network rate saturates cleanly at 100%.
    let m_max = extract_telemetry_metrics(Some(&base_snap(
        10.0,
        Some(45.0),
        50.0,
        u64::MAX,
        NET_ACTIVE_BPS + 1,
    )));
    assert_eq!(m_max.net_pct, 100);
    assert!(m_max.net_rx_active);
    assert!(m_max.net_tx_active);
}

#[test]
fn bilinear_rgba8_resize_covers_extreme_aspect_overflow_and_1x1_dst() {
    // Empty source slice & multiplication overflow cases return None.
    assert!(resize_rgba8_bilinear(&[], 1, 1, 2, 2).is_none());
    assert!(resize_rgba8_bilinear(&[0_u8; 16], u32::MAX, 2, 4, 4).is_none());
    assert!(resize_rgba8_bilinear(&[0_u8; 16], 2, u32::MAX, 4, 4).is_none());
    assert!(resize_rgba8_bilinear(&[0_u8; 16], u32::MAX / 2 + 1, 2, 4, 4).is_none());

    // 2x2 -> 1x1 averages the four pixels cleanly.
    let quad = [
        0, 100, 200, 255,
        100, 100, 200, 255,
        200, 100, 200, 255,
        100, 100, 200, 255,
    ];
    let one = resize_rgba8_bilinear(&quad, 2, 2, 1, 1).expect("1x1 dst ok");
    assert_eq!(one, vec![100, 100, 200, 255]);

    // Extreme 16x1 strip into 4x4 clamps fit_h >= 1 and produces a centered horizontal band.
    let strip = vec![255_u8; 16 * 4];
    let out = resize_rgba8_bilinear(&strip, 16, 1, 4, 4).expect("strip resize ok");
    assert_eq!(out.len(), 4 * 4 * 4);
    assert_eq!(&out[0..4], &[0, 0, 0, 0]);
    let mid_row = (4 + 1) * 4;
    assert_eq!(out[mid_row + 3], 255);
}

#[test]
fn build_stage_rail_state_clamps_bounds_truncates_capsules_and_sanitizes_unicode() {
    let store = StateStore::open_in_memory().expect("in-memory store");
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    let controls = all_65_control_chars();
    assert_eq!(controls.len(), 65);

    model.snapshot.audio_volume_percent = 250;
    model.snapshot.unread_notifications = 50_000;
    model.snapshot.brightness_percent = 120;
    model.brightness_available = true;
    model.wireless_batteries.devices = vec![
        WirelessBatteryDevice {
            id: "no-pct".to_string(),
            name: "No Pct".to_string(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::UPower,
            percent: None,
            charging_state: WirelessChargingState::Discharging,
            level: None,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        },
        WirelessBatteryDevice {
            id: "over".to_string(),
            name: "Over".to_string(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::UPower,
            percent: Some(135),
            charging_state: WirelessChargingState::Charging,
            level: None,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        },
    ];

    let mut hostile = String::from("a");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    for ch in &controls {
        if !ch.is_whitespace() {
            hostile.push(*ch);
        }
    }
    for ws in ALL_18_NON_ASCII_WHITESPACE {
        hostile.push(ws);
    }
    hostile.push('b');

    let mut dirty_item = sample_sni_item("dirty", "tray-icon", None);
    dirty_item.title = hostile.clone();
    model.tray_items = vec![
        dirty_item,
        sample_sni_item("dirty-text", "", Some(&hostile)),
    ];
    let max_caps = niridesk_ipc::stage::MAX_STAGE_RAIL_CAPSULES;
    model.evaluated_rail_capsules = (0..max_caps + 4)
        .map(|i| niridesk_sys::EvaluatedRailCapsule {
            id: format!("cap-{i}\u{202E}\x07"),
            label: format!("lbl-{i}"),
            text: format!("{hostile} {i}"),
            active: i % 2 == 0,
            warn: i == 0,
            detail: niridesk_sys::RailProbeDetail::File(None),
        })
        .collect();

    let state = build_stage_rail_state(model.prepare_test_tray());
    assert_eq!(state.volume_pct, 150);
    assert_eq!(state.unread_notifications, 999);
    assert_eq!(state.brightness_pct, Some(100));
    assert_eq!(state.wireless_battery_pct, Some(100));
    assert_eq!(state.custom_capsules.len(), max_caps);
    for cap in &state.custom_capsules {
        assert!(!cap.id.chars().any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c)));
        assert!(!cap.text.chars().any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c)));
    }
    assert_eq!(state.tray_items[0].label, "a b");
    // Bidi/control-padded label whose sanitized text is `"a b"` (3 chars) is treated as text-only.
    assert_eq!(state.tray_items[1].label, "a b");
    assert_eq!(state.tray_items[1].icon_hash, 0);
    // Longer sanitized label (`"ab cd"`, 5 chars) must NOT be misclassified as text-only.
    model.tray_items = vec![sample_sni_item("five", "", Some("ab cd"))];
    assert_eq!(build_stage_rail_state(model.prepare_test_tray()).tray_items[0].label, "five Title");

    model.brightness_available = false;
    let state_no_br = build_stage_rail_state(&model);
    assert_eq!(state_no_br.brightness_pct, None);

    for (mode, slug) in [
        (niridesk_ipc::PerfMode::Eco, "power_saver"),
        (niridesk_ipc::PerfMode::Balanced, "balanced"),
        (niridesk_ipc::PerfMode::Performance, "performance"),
        (niridesk_ipc::PerfMode::Gaming, "gaming"),
    ] {
        model.snapshot.perf_mode = mode;
        assert_eq!(build_stage_rail_state(&model).perf_mode, slug);
    }
}

#[test]
fn match_desktop_app_for_stage_enforces_priority_and_empty_guards() {
    let apps = vec![
        sample_desktop_app("exec-fallback.desktop", None, "/usr/bin/firefox"),
        sample_desktop_app("wm-match.desktop", Some("org.mozilla.firefox"), "/usr/bin/custom"),
        sample_desktop_app("firefox.desktop", None, "/usr/bin/other"),
        sample_desktop_app("org.mozilla.firefox.desktop", None, "/usr/bin/exact"),
    ];

    assert!(match_desktop_app_for_stage("", &apps).is_none());
    assert!(match_desktop_app_for_stage("   \t\n  ", &apps).is_none());
    assert!(match_desktop_app_for_stage("nonexistent.app", &apps).is_none());

    // Exact desktop stem / StartupWMClass beats last-segment and exec basename matches.
    let exact = match_desktop_app_for_stage("  ORG.MOZILLA.FIREFOX  ", &apps).expect("match");
    assert_eq!(exact.desktop_id, "wm-match.desktop");

    // Without exact/WMClass match, falls back to last-segment or exec basename.
    let fallback_apps = vec![
        sample_desktop_app("runner.desktop", None, "/usr/bin/kitty"),
        sample_desktop_app("firefox.desktop", None, "/usr/bin/other"),
    ];
    let seg = match_desktop_app_for_stage("org.mozilla.firefox", &fallback_apps).expect("seg");
    assert_eq!(seg.desktop_id, "firefox.desktop");
    let bin = match_desktop_app_for_stage("dev.term.kitty", &fallback_apps).expect("bin");
    assert_eq!(bin.desktop_id, "runner.desktop");
}
