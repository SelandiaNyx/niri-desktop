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

    let state = build_stage_rail_state(&model);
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
    for truthy in ["1", " 1 ", "\t1\n", "true", "True", " TRUE "] {
        assert!(env_flag_enabled(Some(truthy)), "expected true for {truthy:?}");
    }
    for falsy in ["0", "false", "FALSE", "yes", "on", "2", "", "   "] {
        assert!(!env_flag_enabled(Some(falsy)), "expected false for {falsy:?}");
    }
    assert!(!env_flag_enabled(None));
}
