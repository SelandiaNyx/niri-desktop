//! Offscreen GTK4 + Cairo unit tests for the modularized `Quick Control Deck` surface.
//!
//! ## What This Module Verifies
//! - Two-column bento horizontal stepping & ring wrapping (`step_ring_index`).
//! - Locale-pure Wi-Fi & Bluetooth tile subtitles and row labels (`ZhCn` / `EnUs`).
//! - Wireless Peripheral Batteries card auto-visibility, signature deduplication, and copy purity.
//! - One-click deep-jump buttons across Audio, Brightness/Night Light, Wi-Fi, Bluetooth, Wireless
//!   Batteries, Performance, and Telemetry closing Quick Deck and emitting valid `UiEvent::OpenStudioCard`.
//! - On-demand CPU/GPU Cairo waveform sample clamping, deduplication, GPU-less degradation, and
//!   headless `cairo::ImageSurface` rendering.

use std::collections::VecDeque;
use std::path::PathBuf;

use gtk4::prelude::*;
use niridesk_design::{Rgb, validate_single_language_copy};
use niridesk_ipc::{
    ShellSurface, StudioTab, SurfaceAction, UiLocale, is_valid_studio_card_id,
};
use niridesk_sys::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization,
    GpuTelemetry, MemoryTelemetry, MprisPlaybackStatus, MprisTrackInfo, NetworkStatus,
    NetworkTelemetry, SinkInfo, StateStore, SystemTelemetrySnapshot, UserDesktopState,
    WifiAccessPoint, WifiSecurity, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};
use tokio::sync::mpsc;

use super::connectivity::{
    compute_wireless_batteries_signature, format_bluetooth_device_row,
    format_bluetooth_tile_subtitle, format_wifi_tile_subtitle,
};
use super::focus_timer::{
    FOCUS_TIMER_NOTIF_EXT_ID, FocusPhase, FocusPreset, FocusRunStatus, FocusTimerSection,
    FocusTimerState, build_completion_notification, format_completed_sessions,
    format_countdown_mm_ss, format_status_caption,
};
use super::media_telemetry::{
    ALBUM_ART_CACHE_CAP, AlbumArtCache, MAX_WAVEFORM_SAMPLES, compute_telemetry_sample_signature,
    draw_compact_waveform, format_mpris_elapsed_total, format_mpris_time_us, push_waveform_sample,
    validate_local_art_path,
};
use super::per_app_mixer::{
    compute_mixer_structure_signature, format_mixer_toggle_label, format_stream_display_name,
};
use super::{QuickDeckSurface, step_ring_index};
use crate::state::{ShellModel, UiEvent};

fn sample_telemetry(cpu_pct: f32, gpu_pct: Option<f32>) -> SystemTelemetrySnapshot {
    let gpus = gpu_pct
        .map(|busy| {
            vec![GpuTelemetry {
                info: GpuDeviceInfo {
                    card_name: "card1".to_string(),
                    sysfs_card_path: PathBuf::from("/sys/class/drm/card1"),
                    sysfs_device_path: PathBuf::from("/sys/class/drm/card1/device"),
                    render_node: Some(PathBuf::from("/dev/dri/renderD128")),
                    pci_bdf: "0000:03:00.0".to_string(),
                    vendor_id: "0x8086".to_string(),
                    device_id: "0xe20b".to_string(),
                    driver: "xe".to_string(),
                    model_name: "Test GPU".to_string(),
                    has_connected_display: true,
                },
                runtime_suspended: false,
                busy_percent: busy,
                engines: GpuEngineUtilization::default(),
                vram_total_bytes: 8 * 1024 * 1024 * 1024,
                vram_used_bytes: 2 * 1024 * 1024 * 1024,
                sysmem_used_bytes: 0,
                act_freq_mhz: 2100,
                cur_freq_mhz: 2100,
                max_freq_mhz: 2600,
                power_profile: None,
                power_watts: Some(42.0),
                power_cap_watts: Some(180.0),
                pkg_temp_c: Some(48.0),
                vram_temp_c: Some(50.0),
                fan_rpm: Some(0),
            }]
        })
        .unwrap_or_default();

    SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: cpu_pct,
            per_core_percent: vec![cpu_pct],
            cur_freq_mhz: 3600,
            min_freq_mhz: 800,
            max_freq_mhz: 5000,
            scaling_driver: "amd-pstate-epp".to_string(),
            scaling_governor: "powersave".to_string(),
            epp: Some("balance_performance".to_string()),
            available_epp: vec!["balance_performance".to_string()],
            package_temp_c: Some(45.0),
        },
        memory: MemoryTelemetry {
            total_bytes: 32 * 1024 * 1024 * 1024,
            available_bytes: 20 * 1024 * 1024 * 1024,
            used_bytes: 12 * 1024 * 1024 * 1024,
            usage_percent: 37.5,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus,
        network: NetworkTelemetry::default(),
    }
}

#[test]
fn quick_deck_horizontal_bento_stepping_wraps_two_column_rows() {
    assert_eq!(step_ring_index(None, 0, 1), None);
    assert_eq!(step_ring_index(Some(0), 2, 1), Some(1));
    assert_eq!(step_ring_index(Some(1), 2, 1), Some(0));
    assert_eq!(step_ring_index(Some(0), 2, -1), Some(1));
    assert_eq!(step_ring_index(Some(3), 4, 1), Some(0));
}

#[test]
fn quick_deck_toggle_tile_and_device_row_formatting_obeys_locale() {
    assert_eq!(
        format_wifi_tile_subtitle(None, UiLocale::ZhCn),
        "正在检测…"
    );
    assert_eq!(
        format_wifi_tile_subtitle(None, UiLocale::EnUs),
        "Detecting…"
    );
    let wired = NetworkStatus {
        nm_state: 70,
        connected: true,
        connectivity: 4,
        primary_connection_type: "802-3-ethernet".to_string(),
        wifi_enabled: true,
        wifi_hardware_enabled: true,
        active_ssid: None,
        vpn_active: false,
        active_vpn_names: Vec::new(),
    };
    assert_eq!(
        format_wifi_tile_subtitle(Some(&wired), UiLocale::ZhCn),
        "有线网络在线"
    );
    assert_eq!(
        format_wifi_tile_subtitle(Some(&wired), UiLocale::EnUs),
        "Wired Connected"
    );

    let dev = BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_AA".to_string(),
        address: "AA:BB:CC:DD:EE:FF".to_string(),
        name: "WH-1000XM5".to_string(),
        icon: "audio-headphones".to_string(),
        paired: true,
        trusted: true,
        connected: true,
        battery_percent: Some(85),
    };
    assert_eq!(
        format_bluetooth_tile_subtitle(true, std::slice::from_ref(&dev), UiLocale::ZhCn),
        "WH-1000XM5 · 85%"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(false, &[], UiLocale::ZhCn),
        "已关闭"
    );
    let zh_row = format_bluetooth_device_row(&dev, UiLocale::ZhCn);
    let en_row = format_bluetooth_device_row(&dev, UiLocale::EnUs);
    assert_eq!(zh_row, "● WH-1000XM5 · 电量 85%");
    assert_eq!(en_row, "● WH-1000XM5 · 85%");
    assert_eq!(
        validate_single_language_copy(
            UiLocale::ZhCn,
            &format_wifi_tile_subtitle(None, UiLocale::ZhCn)
        ),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(
            UiLocale::ZhCn,
            &format_bluetooth_tile_subtitle(false, &[], UiLocale::ZhCn)
        ),
        Ok(())
    );
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en_row), Ok(()));
}

#[test]
fn wireless_batteries_card_visibility_sig_locale_and_copy_purity() {
    let charging = WirelessBatteryDevice {
        id: "dev-1".to_string(),
        name: "Razer DeathAdder V3 HyperSpeed".to_string(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: Some(82),
        charging_state: WirelessChargingState::Charging,
        needs_udev_permission: false,
        dev_path: Some("/dev/hidraw2".to_string()),
        vid_pid: Some("1532:00b2".to_string()),
        mac_address: None,
    };
    let perm_needed = WirelessBatteryDevice {
        id: "dev-2".to_string(),
        name: "Razer Viper V3 Pro".to_string(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: None,
        charging_state: WirelessChargingState::Unknown,
        needs_udev_permission: true,
        dev_path: Some("/dev/hidraw3".to_string()),
        vid_pid: Some("1532:00c1".to_string()),
        mac_address: None,
    };

    let s1 = compute_wireless_batteries_signature(
        &[charging.clone(), perm_needed.clone()],
        UiLocale::ZhCn,
    );
    let s2 = compute_wireless_batteries_signature(
        &[charging.clone(), perm_needed.clone()],
        UiLocale::ZhCn,
    );
    let s3 = compute_wireless_batteries_signature(
        &[charging.clone(), perm_needed.clone()],
        UiLocale::EnUs,
    );
    assert_eq!(s1, s2);
    assert_ne!(s1, s3);

    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckWirelessUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        assert!(!deck.connectivity.wireless_card.property::<bool>("visible"));

        model.wireless_batteries.devices = vec![charging, perm_needed];
        deck.sync_from_model(&model);
        assert!(deck.connectivity.wireless_card.property::<bool>("visible"));
        assert_eq!(
            deck.connectivity.wireless_title.text().as_str(),
            "无线外设电量"
        );
        assert_eq!(
            deck.connectivity.wireless_manage_btn.label().as_deref(),
            Some("管理")
        );

        let first_row_before = deck.connectivity.wireless_list_box.first_child().unwrap();
        deck.sync_from_model(&model);
        let first_row_after = deck.connectivity.wireless_list_box.first_child().unwrap();
        assert_eq!(first_row_before, first_row_after);

        model.snapshot.locale = UiLocale::EnUs;
        deck.sync_from_model(&model);
        assert_eq!(
            deck.connectivity.wireless_title.text().as_str(),
            "Wireless Batteries"
        );
        assert_eq!(
            deck.connectivity.wireless_manage_btn.label().as_deref(),
            Some("Manage")
        );
        let en_pairs =
            crate::surfaces::collect_widget_copy_strings(&deck.connectivity.wireless_card);
        assert!(!en_pairs.is_empty());
        for (ctx, txt) in en_pairs {
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &txt),
                Ok(()),
                "invalid EnUs copy at {ctx}: {txt:?}"
            );
        }

        model.snapshot.locale = UiLocale::ZhCn;
        deck.sync_from_model(&model);
        let zh_pairs =
            crate::surfaces::collect_widget_copy_strings(&deck.connectivity.wireless_card);
        assert!(!zh_pairs.is_empty());
        for (ctx, txt) in zh_pairs {
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, &txt),
                Ok(()),
                "invalid ZhCn copy at {ctx}: {txt:?}"
            );
        }
    });
}

#[test]
fn quick_deck_deep_jump_buttons_close_deck_and_emit_valid_open_studio_card() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckJumpUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.wireless_batteries.devices = vec![WirelessBatteryDevice {
            id: "perm-mouse".to_string(),
            name: "Wireless Mouse".to_string(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::RazerHidraw,
            percent: None,
            charging_state: WirelessChargingState::Unknown,
            needs_udev_permission: true,
            dev_path: Some("/dev/hidraw3".to_string()),
            vid_pid: Some("1532:00b9".to_string()),
            mac_address: None,
        }];

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        // Locate the per-device permission CTA button inside the first wireless battery row
        let row_box = deck
            .connectivity
            .wireless_list_box
            .first_child()
            .unwrap()
            .downcast::<gtk4::Box>()
            .unwrap();
        let top_box = row_box
            .first_child()
            .unwrap()
            .downcast::<gtk4::Box>()
            .unwrap();
        let perm_btn = top_box
            .last_child()
            .unwrap()
            .downcast::<gtk4::Button>()
            .unwrap();

        let cases: [(&gtk4::Button, StudioTab, &str); 8] = [
            (
                &deck.audio_brightness.audio_studio_btn,
                StudioTab::AudioCapture,
                "audio-master",
            ),
            (
                &deck.audio_brightness.display_studio_btn,
                StudioTab::DisplayInput,
                "display-luminance",
            ),
            (
                &deck.connectivity.wifi_studio_btn,
                StudioTab::NetworkRemote,
                "net-wifi",
            ),
            (
                &deck.connectivity.bt_studio_btn,
                StudioTab::NetworkRemote,
                "net-bluetooth",
            ),
            (
                &deck.connectivity.wireless_manage_btn,
                StudioTab::PerformanceGaming,
                "perf-wireless-battery",
            ),
            (
                &perm_btn,
                StudioTab::PerformanceGaming,
                "perf-wireless-battery",
            ),
            (
                &deck.power_theme.perf_studio_btn,
                StudioTab::PerformanceGaming,
                "perf-scx-silicon",
            ),
            (
                &deck.media_telemetry.tele_studio_btn,
                StudioTab::PerformanceGaming,
                "perf-cockpit",
            ),
        ];

        for (btn, expected_tab, expected_card) in cases {
            assert!(is_valid_studio_card_id(expected_card));
            btn.emit_clicked();

            let ev1 = ui_rx.try_recv().expect("QuickDeck Close event expected");
            assert!(matches!(
                ev1,
                UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                }
            ));

            let ev2 = ui_rx.try_recv().expect("OpenStudioCard event expected");
            match ev2 {
                UiEvent::OpenStudioCard { tab, card_id } => {
                    assert_eq!(tab, expected_tab);
                    assert_eq!(card_id, expected_card);
                }
                _ => panic!("expected UiEvent::OpenStudioCard"),
            }
            assert!(ui_rx.try_recv().is_err());
        }
    });
}

#[test]
fn quick_deck_cairo_waveforms_clamp_dedup_and_render_cleanly() {
    let mut ring = VecDeque::new();
    for i in 0..40 {
        push_waveform_sample(&mut ring, (i as f32) * 5.0 - 10.0);
    }
    assert_eq!(ring.len(), MAX_WAVEFORM_SAMPLES);
    assert!(ring.iter().all(|&v| (0.0..=100.0).contains(&v)));
    push_waveform_sample(&mut ring, f32::NAN);
    assert_eq!(ring.back().copied(), Some(0.0));

    let t1 = sample_telemetry(24.0, Some(38.0));
    let t2 = sample_telemetry(25.0, Some(38.0));
    assert_eq!(
        compute_telemetry_sample_signature(&t1),
        compute_telemetry_sample_signature(&t1)
    );
    assert_ne!(
        compute_telemetry_sample_signature(&t1),
        compute_telemetry_sample_signature(&t2)
    );

    // Render 0, 1, 2, and full 28-sample waveforms onto an offscreen Cairo ARGB32 surface
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 24).unwrap();
    let cr = cairo::Context::new(&surf).unwrap();
    for count in [0usize, 1, 2, 28] {
        let mut samples = VecDeque::new();
        for idx in 0..count {
            push_waveform_sample(&mut samples, ((idx * 17) % 100) as f32);
        }
        draw_compact_waveform(
            &cr,
            320.0,
            24.0,
            &samples,
            Rgb::new(57, 197, 187),
            Rgb::new(16, 20, 28),
            Rgb::new(90, 100, 120),
        );
    }

    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckWaveUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        model.telemetry = Some(t1.clone());
        deck.sync_from_model(&model);
        assert_eq!(deck.media_telemetry.cpu_history.borrow().len(), 1);
        assert_eq!(deck.media_telemetry.gpu_history.borrow().len(), 1);
        assert!(deck.media_telemetry.gpu_wave.property::<bool>("visible"));

        // Identical snapshot must not append duplicate points
        deck.sync_from_model(&model);
        assert_eq!(deck.media_telemetry.cpu_history.borrow().len(), 1);

        // GPU-less snapshot gracefully hides `gpu_wave`
        model.telemetry = Some(sample_telemetry(41.0, None));
        deck.sync_from_model(&model);
        assert_eq!(deck.media_telemetry.cpu_history.borrow().len(), 2);
        assert!(!deck.media_telemetry.gpu_wave.property::<bool>("visible"));
    });
}

#[test]
fn quick_deck_all_widgets_and_tooltips_obey_strict_single_language_copy() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckCopyUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        for loc in [UiLocale::ZhCn, UiLocale::EnUs, UiLocale::ZhCn] {
            model.snapshot.locale = loc;
            model.audio.sinks = vec![SinkInfo {
                index: 1,
                name: "alsa_output.test".to_string(),
                description: niridesk_design::tr(loc, "PipeWire 主声卡", "Built-in Audio")
                    .to_string(),
                volume_percent: 65,
                muted: false,
                is_default: true,
                icon_name: None,
                active_port: None,
                state: "RUNNING".to_string(),
            }];
            model.network_status = Some(NetworkStatus {
                nm_state: 70,
                connected: true,
                connectivity: 4,
                primary_connection_type: "802-11-wireless".to_string(),
                wifi_enabled: true,
                wifi_hardware_enabled: true,
                active_ssid: Some("NiriDesk".to_string()),
                vpn_active: false,
                active_vpn_names: Vec::new(),
            });
            model.wifi_aps = vec![WifiAccessPoint {
                ap_path: "/org/freedesktop/NetworkManager/AccessPoint/1".to_string(),
                device_path: "/org/freedesktop/NetworkManager/Devices/2".to_string(),
                ssid: "NiriDesk".to_string(),
                signal_percent: 88,
                security: WifiSecurity::Wpa3,
                frequency_mhz: 5180,
                active: true,
            }];
            model.bluetooth.adapter = Some(BluetoothAdapterInfo {
                object_path: "/org/bluez/hci0".to_string(),
                address: "AA:BB:CC:DD:EE:01".to_string(),
                alias: "NiriDesk".to_string(),
                powered: true,
                discovering: false,
            });
            model.bluetooth.devices = vec![BluetoothDeviceInfo {
                object_path: "/org/bluez/hci0/dev_1".to_string(),
                address: "11:22:33:44:55:66".to_string(),
                name: niridesk_design::tr(loc, "无线蓝牙耳机", "Bluetooth Headset").to_string(),
                icon: "audio-headphones".to_string(),
                paired: true,
                trusted: true,
                connected: true,
                battery_percent: Some(90),
            }];
            model.mpris = Some(MprisTrackInfo {
                bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
                player_identity: "mpv".to_string(),
                status: MprisPlaybackStatus::Playing,
                title: niridesk_design::tr(loc, "空间空间原声", "Nocturne").to_string(),
                artist: "NiriDesk".to_string(),
                album: String::new(),
                art_url: None,
                length_us: Some(120_000_000),
                position_us: 30_000_000,
            });
            let mut tele = sample_telemetry(32.0, Some(18.0));
            tele.gpus[0].info.model_name = "Intel Arc B580".to_string();
            model.telemetry = Some(tele);

            deck.sync_from_model(&model);
            let pairs = crate::surfaces::collect_widget_copy_strings(&deck.window);
            assert!(!pairs.is_empty());
            for (ctx, txt) in pairs {
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "invalid {loc:?} copy at {ctx}: {txt:?}"
                );
            }
        }
    });
}

#[test]
fn mpris_time_formatting_and_safe_local_art_validation() {
    assert_eq!(format_mpris_time_us(-1_000_000), "00:00");
    assert_eq!(format_mpris_time_us(0), "00:00");
    assert_eq!(format_mpris_time_us(65_000_000), "01:05");
    assert_eq!(format_mpris_time_us(3_661_000_000), "1:01:01");
    assert_eq!(
        format_mpris_elapsed_total(190_000_000, Some(120_000_000)),
        "02:00 / 02:00"
    );
    assert_eq!(
        format_mpris_elapsed_total(-5_000_000, Some(120_000_000)),
        "00:00 / 02:00"
    );
    assert_eq!(format_mpris_elapsed_total(12_000_000, None), "00:12 / 00:00");

    // Reject network URLs, remote hosts, data URIs, traversal, and non-image extensions
    assert_eq!(validate_local_art_path("https://example.com/art.png"), None);
    assert_eq!(validate_local_art_path("http://127.0.0.1/art.png"), None);
    assert_eq!(
        validate_local_art_path("data:image/png;base64,iVBORw0KGgo="),
        None
    );
    assert_eq!(validate_local_art_path("file://evil.host/tmp/art.png"), None);
    assert_eq!(validate_local_art_path("file:///tmp/../etc/passwd.png"), None);
    assert_eq!(validate_local_art_path("file:///tmp/art.png%00.jpg"), None);
    assert_eq!(validate_local_art_path("file:///tmp/not-an-image.txt"), None);
    assert_eq!(validate_local_art_path("file:///tmp"), None);

    // Valid temp local PNG with percent-encoded space
    let dir = std::env::temp_dir().join(format!("niridesk-art-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let img_path = dir.join("cover art.png");
    std::fs::write(&img_path, b"stub-png").unwrap();

    let url = format!("file://{}/cover%20art.png", dir.display());
    assert_eq!(validate_local_art_path(&url), Some(img_path.clone()));
    let localhost_url = format!("file://localhost{}/cover%20art.png", dir.display());
    assert_eq!(validate_local_art_path(&localhost_url), Some(img_path));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn album_art_cache_enforces_lru_4_and_clears_cleanly() {
    let mk_tex = |v: u8| {
        let bytes = glib::Bytes::from_owned(vec![v, v, v, 255]);
        gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
    };
    let mut cache = AlbumArtCache::default();
    for i in 0..4u8 {
        cache.insert(PathBuf::from(format!("/art/{i}.png")), mk_tex(i));
    }
    assert_eq!(cache.len(), ALBUM_ART_CACHE_CAP);
    // Touch entry 0 so entry 1 becomes LRU
    assert!(cache.get(std::path::Path::new("/art/0.png")).is_some());
    cache.insert(PathBuf::from("/art/4.png"), mk_tex(4));
    assert_eq!(cache.len(), ALBUM_ART_CACHE_CAP);
    assert!(cache.contains(std::path::Path::new("/art/0.png")));
    assert!(!cache.contains(std::path::Path::new("/art/1.png")));
    assert!(cache.contains(std::path::Path::new("/art/4.png")));
    cache.clear();
    assert_eq!(cache.len(), 0);
}

#[test]
fn per_app_mixer_signature_diff_and_copy_purity() {
    use niridesk_sys::SinkInputInfo;
    let sinks = vec![
        SinkInfo {
            index: 1,
            name: "speakers".to_string(),
            description: "Speakers".to_string(),
            volume_percent: 65,
            muted: false,
            is_default: true,
            icon_name: None,
            active_port: None,
            state: "RUNNING".to_string(),
        },
        SinkInfo {
            index: 2,
            name: "headphones".to_string(),
            description: "Headphones".to_string(),
            volume_percent: 50,
            muted: false,
            is_default: false,
            icon_name: None,
            active_port: None,
            state: "IDLE".to_string(),
        },
    ];
    let mk_stream = |vol: u16, muted: bool, sink_index: u32| SinkInputInfo {
        index: 42,
        sink_index,
        app_name: "Firefox".to_string(),
        binary_name: Some("firefox".to_string()),
        media_name: Some("Audio".to_string()),
        icon_name: Some("firefox".to_string()),
        pid: Some(1234),
        volume_percent: vol,
        muted,
        corked: false,
    };

    let s_a = compute_mixer_structure_signature(&[mk_stream(60, false, 1)], &sinks, false, UiLocale::ZhCn);
    let s_b = compute_mixer_structure_signature(&[mk_stream(90, true, 1)], &sinks, false, UiLocale::ZhCn);
    // Pure volume/mute changes MUST keep identical structural signature so sliders never rebuild mid-drag
    assert_eq!(s_a, s_b);
    let s_moved = compute_mixer_structure_signature(&[mk_stream(60, false, 2)], &sinks, false, UiLocale::ZhCn);
    assert_ne!(s_a, s_moved);
    let s_en = compute_mixer_structure_signature(&[mk_stream(60, false, 1)], &sinks, false, UiLocale::EnUs);
    assert_ne!(s_a, s_en);

    assert_eq!(format_stream_display_name(&mk_stream(60, false, 1)), "Firefox · Audio");
    assert_eq!(format_mixer_toggle_label(0, UiLocale::ZhCn), "应用");
    assert_eq!(format_mixer_toggle_label(3, UiLocale::ZhCn), "应用 3");
    assert_eq!(format_mixer_toggle_label(0, UiLocale::EnUs), "Apps");
    assert_eq!(format_mixer_toggle_label(3, UiLocale::EnUs), "Apps 3");
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &format_mixer_toggle_label(2, UiLocale::ZhCn)),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &format_mixer_toggle_label(2, UiLocale::EnUs)),
        Ok(())
    );
}

#[test]
fn quick_deck_mixer_mic_mute_and_mpris2_widgets_wire_and_stay_locale_pure() {
    use niridesk_sys::SinkInputInfo;
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckW2CUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        // 1. Mic mute pill emits ToggleMicMute
        deck.audio_brightness.mic_mute_btn.emit_clicked();
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::ToggleMicMute)));

        // 2. Empty per-app mixer state renders 0 stream rows and toggles cleanly
        assert_eq!(deck.audio_brightness.per_app_mixer.rendered_stream_count(), 0);
        assert!(!deck.audio_brightness.per_app_mixer.revealer.reveals_child());
        deck.audio_brightness.per_app_mixer.expand_btn.emit_clicked();
        assert!(deck.audio_brightness.per_app_mixer.revealer.reveals_child());
        assert!(!deck.audio_brightness.sink_revealer.reveals_child());

        // 3. Populate 2 sinks + 1 stream & verify .nd-user-content + mute/move events
        let set_sinks = |m: &mut ShellModel, loc: UiLocale| {
            m.audio.sinks = vec![
                SinkInfo {
                    index: 1,
                    name: "speakers".to_string(),
                    description: niridesk_design::tr(loc, "主扬声器", "Speakers").to_string(),
                    volume_percent: 65,
                    muted: false,
                    is_default: true,
                    icon_name: None,
                    active_port: None,
                    state: "RUNNING".to_string(),
                },
                SinkInfo {
                    index: 2,
                    name: "headphones".to_string(),
                    description: niridesk_design::tr(loc, "耳机输出", "Headphones").to_string(),
                    volume_percent: 40,
                    muted: false,
                    is_default: false,
                    icon_name: None,
                    active_port: None,
                    state: "IDLE".to_string(),
                },
            ];
        };
        let init_loc = model.locale();
        set_sinks(&mut model, init_loc);
        model.audio.sink_inputs = vec![SinkInputInfo {
            index: 77,
            sink_index: 1,
            app_name: "Spotify".to_string(),
            binary_name: Some("spotify".to_string()),
            media_name: Some("Music".to_string()),
            icon_name: Some("spotify".to_string()),
            pid: Some(555),
            volume_percent: 70,
            muted: false,
            corked: false,
        }];
        deck.sync_from_model(&model);
        assert_eq!(deck.audio_brightness.per_app_mixer.rendered_stream_count(), 1);

        // 4. Multi-player switcher hidden with 1 player, visible with 2 players
        let p1 = MprisTrackInfo {
            bus_name: "org.mpris.MediaPlayer2.spotify".to_string(),
            player_identity: "Spotify".to_string(),
            status: MprisPlaybackStatus::Playing,
            title: "Signal".to_string(),
            artist: "NiriDesk".to_string(),
            album: String::new(),
            art_url: None,
            length_us: Some(200_000_000),
            position_us: 45_000_000,
        };
        let p2 = MprisTrackInfo {
            bus_name: "org.mpris.MediaPlayer2.firefox.instance_1".to_string(),
            player_identity: "Firefox".to_string(),
            status: MprisPlaybackStatus::Paused,
            title: "Podcast".to_string(),
            artist: "Host".to_string(),
            album: String::new(),
            art_url: None,
            length_us: Some(600_000_000),
            position_us: 10_000_000,
        };
        deck.update_mpris_players(vec![p1.clone()], &model);
        assert!(!deck.media_telemetry.mpris_player_row.property::<bool>("visible"));
        assert!(deck.media_telemetry.mpris_scrubber_row.property::<bool>("visible"));

        deck.update_mpris_players(vec![p1, p2], &model);
        assert!(deck.media_telemetry.mpris_player_row.property::<bool>("visible"));
        deck.media_telemetry.mpris_player_btn.emit_clicked();
        match ui_rx.try_recv() {
            Ok(UiEvent::SelectMprisPlayer(bus)) => {
                assert_eq!(bus, "org.mpris.MediaPlayer2.firefox.instance_1");
            }
            _ => panic!("expected UiEvent::SelectMprisPlayer"),
        }

        // 5. Copy purity across both locales with populated mixer + multi-player MPRIS
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            set_sinks(&mut model, loc);
            deck.sync_from_model(&model);
            let pairs = crate::surfaces::collect_widget_copy_strings(&deck.window);
            assert!(!pairs.is_empty());
            for (ctx, txt) in pairs {
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "invalid {loc:?} copy at {ctx}: {txt:?}"
                );
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Focus / Pomodoro & 20-20-20 Eye-Break Timer Capsule Unit Tests (Track W7-B)
// ---------------------------------------------------------------------------

#[test]
fn focus_timer_presets_expose_exact_durations_and_cycle_order() {
    use std::time::Duration;

    assert_eq!(FocusPreset::Pomodoro.work_duration(), Duration::from_secs(25 * 60));
    assert_eq!(FocusPreset::Pomodoro.break_duration(), Duration::from_secs(5 * 60));
    assert_eq!(FocusPreset::DeepWork.work_duration(), Duration::from_secs(50 * 60));
    assert_eq!(FocusPreset::DeepWork.break_duration(), Duration::from_secs(10 * 60));
    assert_eq!(FocusPreset::EyeBreak.work_duration(), Duration::from_secs(20 * 60));
    assert_eq!(FocusPreset::EyeBreak.break_duration(), Duration::from_secs(20));

    let mut st = FocusTimerState::new();
    assert_eq!(st.preset(), FocusPreset::Pomodoro);
    assert_eq!(st.cycle_preset(), FocusPreset::DeepWork);
    assert_eq!(st.cycle_preset(), FocusPreset::EyeBreak);
    assert_eq!(st.cycle_preset(), FocusPreset::Pomodoro);
}

#[test]
fn focus_timer_countdown_formatting_rounds_up_while_running() {
    use std::time::Duration;

    assert_eq!(format_countdown_mm_ss(Duration::ZERO), "00:00");
    assert_eq!(format_countdown_mm_ss(Duration::from_millis(1)), "00:01");
    assert_eq!(format_countdown_mm_ss(Duration::from_millis(19_001)), "00:20");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(20)), "00:20");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(25 * 60)), "25:00");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(50 * 60)), "50:00");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(3661)), "1:01:01");
}

#[test]
fn focus_timer_pause_resume_accumulates_exact_elapsed_without_drift() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    assert_eq!(st.status(), FocusRunStatus::Idle);

    st.start_at(t0);
    assert_eq!(st.status(), FocusRunStatus::Running);
    // Double-start must not reset `running_since`.
    st.start_at(t0 + Duration::from_secs(30));
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(120)), Duration::from_secs(120));

    // Pause after 2m, wait 5m paused, resume, run 3m => total elapsed 5m.
    st.pause_at(t0 + Duration::from_secs(120));
    assert_eq!(st.status(), FocusRunStatus::Paused);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(420)), Duration::from_secs(120));
    assert_eq!(st.remaining_at(t0 + Duration::from_secs(420)), Duration::from_secs(18 * 60));

    st.start_at(t0 + Duration::from_secs(420));
    let t_end = t0 + Duration::from_secs(600);
    assert_eq!(st.elapsed_at(t_end), Duration::from_secs(300));
    assert_eq!(st.remaining_at(t_end), Duration::from_secs(15 * 60));
    assert!((st.progress_at(t_end) - 0.25).abs() < 1e-6);
}

#[test]
fn focus_timer_work_break_transitions_and_completion_counter() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    st.start_at(t0);

    // 1ms before 20m: not yet due.
    assert_eq!(
        st.advance_if_due_at(t0 + Duration::from_secs(20 * 60) - Duration::from_millis(1)),
        None
    );

    // At 20m: completes Work -> transitions to Break, pauses at Idle, increments counter.
    let done_work = st
        .advance_if_due_at(t0 + Duration::from_secs(20 * 60))
        .expect("work phase completion expected");
    assert_eq!(done_work.preset, FocusPreset::EyeBreak);
    assert_eq!(done_work.completed_phase, FocusPhase::Work);
    assert_eq!(done_work.next_phase, FocusPhase::Break);
    assert_eq!(done_work.completed_sessions, 1);
    assert_eq!(st.phase(), FocusPhase::Break);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert!(!st.is_running());
    assert_eq!(st.remaining_at(t0 + Duration::from_secs(20 * 60)), Duration::from_secs(20));

    // Start 20s eye rest -> completes Break -> back to Work, counter stays 1.
    let t1 = t0 + Duration::from_secs(20 * 60 + 2);
    st.start_at(t1);
    let done_break = st
        .advance_if_due_at(t1 + Duration::from_secs(20))
        .expect("break phase completion expected");
    assert_eq!(done_break.completed_phase, FocusPhase::Break);
    assert_eq!(done_break.next_phase, FocusPhase::Work);
    assert_eq!(done_break.completed_sessions, 1);
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
}

#[test]
fn focus_timer_skip_and_reset_edge_cases() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.start_at(t0);

    // Skip while running preserves running state and does not increment completed_sessions.
    assert_eq!(st.skip_phase_at(t0 + Duration::from_secs(60)), FocusPhase::Break);
    assert!(st.is_running());
    assert_eq!(st.completed_sessions(), 0);
    assert_eq!(st.remaining_at(t0 + Duration::from_secs(60)), Duration::from_secs(5 * 60));

    // Pause then skip keeps paused/idle at zero elapsed.
    st.pause_at(t0 + Duration::from_secs(90));
    assert_eq!(st.skip_phase_at(t0 + Duration::from_secs(95)), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(95)), Duration::ZERO);

    // Complete one session, then reset preserves completed_sessions while returning to Work/Idle.
    st.start_at(t0 + Duration::from_secs(100));
    assert!(st.advance_if_due_at(t0 + Duration::from_secs(100 + 25 * 60)).is_some());
    assert_eq!(st.completed_sessions(), 1);
    st.reset();
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.completed_sessions(), 1);
}

#[test]
fn focus_timer_overshoot_clamps_progress_and_handles_extra_time_gracefully() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::DeepWork);
    st.start_at(t0);

    let way_past = t0 + Duration::from_secs(120 * 60);
    assert_eq!(st.elapsed_at(way_past), Duration::from_secs(50 * 60));
    assert_eq!(st.remaining_at(way_past), Duration::ZERO);
    assert_eq!(st.progress_at(way_past), 1.0);

    // Advance after system suspend / overshoot triggers exactly once and resets cleanly.
    let done = st.advance_if_due_at(way_past).unwrap();
    assert_eq!(done.completed_phase, FocusPhase::Work);
    assert_eq!(done.next_phase, FocusPhase::Break);
    assert_eq!(st.advance_if_due_at(way_past), None);
}

#[test]
fn focus_timer_completion_notifications_obey_single_language_copy() {
    for preset in FocusPreset::ALL {
        for completed_phase in [FocusPhase::Work, FocusPhase::Break] {
            let completion = super::focus_timer::FocusCompletion {
                preset,
                completed_phase,
                next_phase: completed_phase.toggle(),
                completed_sessions: 2,
            };
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let n = build_completion_notification(completion, loc);
                assert_eq!(n.sync_tag.as_deref(), Some("niridesk-focus-timer"));
                assert_eq!(
                    validate_single_language_copy(loc, &n.summary),
                    Ok(()),
                    "invalid {loc:?} summary for {preset:?}/{completed_phase:?}: {:?}",
                    n.summary
                );
                assert_eq!(
                    validate_single_language_copy(loc, &n.body),
                    Ok(()),
                    "invalid {loc:?} body for {preset:?}/{completed_phase:?}: {:?}",
                    n.body
                );
            }
        }
    }
    const { assert!(FOCUS_TIMER_NOTIF_EXT_ID > 1_000_000) };
}

#[test]
fn focus_timer_all_helpers_obey_strict_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for preset in FocusPreset::ALL {
            for s in [
                preset.label(loc),
                preset.short_label(loc),
                preset.spec_tooltip(loc),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "invalid {loc:?} preset copy: {s:?}"
                );
            }
            for phase in [FocusPhase::Work, FocusPhase::Break] {
                for status in [
                    FocusRunStatus::Idle,
                    FocusRunStatus::Running,
                    FocusRunStatus::Paused,
                ] {
                    let cap = format_status_caption(preset, phase, status, loc);
                    assert_eq!(
                        validate_single_language_copy(loc, cap),
                        Ok(()),
                        "invalid {loc:?} status copy: {cap:?}"
                    );
                }
            }
        }
        let done = format_completed_sessions(3, loc);
        assert_eq!(validate_single_language_copy(loc, &done), Ok(()));
    }
}

#[test]
fn focus_timer_widget_zero_timers_when_idle_or_paused_and_swaps_on_unmap() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let section = FocusTimerSection::build(&model, &ui_tx);

        // Idle: ZERO timers
        assert!(!section.has_ui_tick());
        assert!(!section.has_bg_oneshot());
        assert_eq!(section.countdown_text(), "25:00");

        // Mapped + Running => 1 Hz UI tick ONLY, no bg one-shot
        section.set_mapped_for_test(true);
        section.play_pause_btn.emit_clicked();
        assert!(section.has_ui_tick());
        assert!(!section.has_bg_oneshot());

        // Unmapped/Unrealized + Running => stops UI tick, schedules single bg one-shot
        section.set_mapped_for_test(false);
        assert!(!section.has_ui_tick());
        assert!(section.has_bg_oneshot());

        // Re-mapped + Running => cancels bg one-shot, resumes 1 Hz UI tick
        section.set_mapped_for_test(true);
        assert!(section.has_ui_tick());
        assert!(!section.has_bg_oneshot());

        // Paused => ZERO timers
        section.play_pause_btn.emit_clicked();
        assert!(!section.has_ui_tick());
        assert!(!section.has_bg_oneshot());

        // Start in background, then Reset => ZERO timers
        section.set_mapped_for_test(false);
        section.play_pause_btn.emit_clicked();
        assert!(section.has_bg_oneshot());
        section.reset_btn.emit_clicked();
        assert!(!section.has_ui_tick());
        assert!(!section.has_bg_oneshot());
    });
}

#[test]
fn focus_timer_survives_unrealize_rebuild_with_exact_remaining_time() {
    use std::time::{Duration, Instant};

    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();

        let first = FocusTimerSection::build(&model, &ui_tx);
        let shared_state = first.state_handle();
        let started_ago = Instant::now() - Duration::from_secs(90);
        {
            let mut st = shared_state.borrow_mut();
            st.set_preset(FocusPreset::Pomodoro);
            st.start_at(started_ago);
        }
        drop(first);

        // Rebuild a fresh section reusing the Instant-based state (simulating full unrealize rebuild).
        let rebuilt = FocusTimerSection::build_with_state(&model, shared_state, &ui_tx);
        let text = rebuilt.countdown_text();
        assert!(
            text == "23:30" || text == "23:29",
            "expected ~23:30 remaining after rebuild, got {text}"
        );
        assert!(rebuilt.status_text().contains("专注") || rebuilt.status_text().contains("Focus"));
        assert_eq!(rebuilt.sessions_text(), format_completed_sessions(0, model.locale()));
    });
}

#[test]
fn focus_timer_quick_deck_accordion_and_strict_copy_in_both_locales() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckFocusUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        // Collapsible drawer starts closed and participates in Quick Deck accordion
        assert!(!deck.focus_timer.controls_revealer.reveals_child());
        deck.focus_timer.expand_btn.emit_clicked();
        assert!(deck.focus_timer.controls_revealer.reveals_child());
        assert!(!deck.audio_brightness.sink_revealer.reveals_child());

        deck.audio_brightness.sink_expand_btn.emit_clicked();
        assert!(!deck.focus_timer.controls_revealer.reveals_child());
        assert!(deck.audio_brightness.sink_revealer.reveals_child());

        // Switching presets via drawer updates countdown and stays strictly single-language
        deck.focus_timer.expand_btn.emit_clicked();
        deck.focus_timer.preset_btns[1].emit_clicked();
        assert_eq!(deck.focus_timer.countdown_text(), "50:00");
        deck.focus_timer.preset_btns[2].emit_clicked();
        assert_eq!(deck.focus_timer.countdown_text(), "20:00");
        deck.focus_timer.skip_btn.emit_clicked();
        assert_eq!(deck.focus_timer.countdown_text(), "00:20");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            deck.sync_from_model(&model);
            let pairs = crate::surfaces::collect_widget_copy_strings(&deck.focus_timer.card);
            assert!(!pairs.is_empty());
            for (ctx, txt) in pairs {
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "invalid {loc:?} focus timer copy at {ctx}: {txt:?}"
                );
            }
        }
    });
}
