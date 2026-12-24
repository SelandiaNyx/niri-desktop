//! Unit tests covering Stage rail hashing, icon resize, residence policy, and state projection.

use std::collections::HashSet;

use niridesk_design::StageUiResidencePolicy;
use niridesk_design::telemetry_policy::NET_ACTIVE_BPS;
use niridesk_sys::{MprisPlaybackStatus, SniItemSnapshot, SniItemStatus, SystemTelemetrySnapshot};

use super::icon_raster::build_ui_icon_specs;
use super::state_projection::extract_telemetry_metrics;
use super::*;
use crate::state::ShellModel;

    use niridesk_sys::{SniIconPixmap, SniItemCategory, StateStore, UserDesktopState};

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
    fn tray_icon_hash_is_deterministic_non_zero_and_sensitive_to_state_changes() {
        let mut a = sample_sni_item("fcitx", "fcitx-kbd", None);
        let h1 = compute_tray_icon_hash(&a);
        assert_ne!(h1, 0);
        assert_eq!(h1, compute_tray_icon_hash(&a));

        // Changing icon name (e.g. IME switching EN <-> ZH) must change hash!
        a.icon_name = "fcitx-pinyin".to_string();
        let h2 = compute_tray_icon_hash(&a);
        assert_ne!(h1, h2);

        // Changing pixmap pixels must also change hash!
        a.icon_pixmap = Some(SniIconPixmap {
            width: 2,
            height: 2,
            rgba8: vec![255; 16],
            cairo_bgra8_premultiplied: vec![255; 16],
        });
        let h3 = compute_tray_icon_hash(&a);
        assert_ne!(h2, h3);
    }

    #[test]
    fn build_stage_rail_state_is_metadata_only_and_handles_text_only_tray_items() {
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.tray_items = vec![
            sample_sni_item("fcitx_text", "", Some("中")),
            sample_sni_item("steam", "steam", None),
            SniItemSnapshot {
                status: SniItemStatus::Passive,
                ..sample_sni_item("hidden_passive", "hidden", None)
            },
        ];

        let state = build_stage_rail_state(&model);
        assert!(state.rail_visible);
        assert_eq!(state.tray_total_count, 2);
        assert_eq!(state.tray_items.len(), 2);
        assert_eq!(state.tray_items[0].label, "中");
        assert_eq!(state.tray_items[0].icon_hash, 0);
        assert_ne!(state.tray_items[1].icon_hash, 0);
        assert!(state.tray_items[1].has_menu);
        assert!(state.ui_icon_hash("telem_cpu").is_some());
        assert!(state.ui_icon_hash("telem_gpu").is_some());
        assert!(state.ui_icon_hash("telem_mem").is_some());
        assert_eq!(build_ui_icon_specs(&model).len(), 11);
    }

    #[test]
    fn extract_telemetry_metrics_populates_mem_used_and_net_activity_flags() {
        use niridesk_sys::{CpuTelemetry, MemoryTelemetry, NetworkTelemetry};

        let none_metrics = extract_telemetry_metrics(None);
        assert_eq!(none_metrics.mem_used_label, None);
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
        // Top row (y=0) is letterbox transparent padding.
        assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
        // Center pixel (4, 4) is opaque cyan.
        let center = (4 * 8 + 4) * 4;
        assert_eq!(dst[center], 57);
        assert_eq!(dst[center + 1], 197);
        assert_eq!(dst[center + 2], 187);
        assert_eq!(dst[center + 3], 255);
    }

    #[test]
    fn residence_policy_controls_overlay_unrealize_and_retire_delays() {
        assert!(should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::BalancedResident,
            "niridesk-omniray"
        ));
        assert!(should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::EcoOnDemand,
            "niridesk-omniray"
        ));
        assert!(!should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::UltraLowLatency,
            "niridesk-omniray"
        ));
        assert!(should_unrealize_overlay_on_retire(
            StageUiResidencePolicy::UltraLowLatency,
            "niridesk-polkit"
        ));
        assert!(
            overlay_retire_unrealize_delay(StageUiResidencePolicy::EcoOnDemand)
                < overlay_retire_unrealize_delay(StageUiResidencePolicy::BalancedResident)
        );
    }

    #[test]
    fn build_ui_icon_specs_emits_strictly_unique_slots_when_all_optional_indicators_are_active() {
        crate::run_on_gtk_test_thread(|| {
            use niridesk_sys::{
                MprisTrackInfo, WirelessBatteryDevice, WirelessBatterySource, WirelessChargingState,
                WirelessDeviceKind,
            };

            let store = StateStore::open_in_memory().unwrap();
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
        use super::coordinator_and_actions::env_flag_enabled;

        assert!(env_flag_enabled(Some("1")));
        assert!(env_flag_enabled(Some("true")));
        assert!(env_flag_enabled(Some(" TRUE ")));
        assert!(!env_flag_enabled(Some("0")));
        assert!(!env_flag_enabled(Some("false")));
        assert!(!env_flag_enabled(Some("")));
        assert!(!env_flag_enabled(None));
    }
