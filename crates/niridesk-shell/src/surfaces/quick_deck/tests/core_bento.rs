//! Quick Deck tests covering two-column bento stepping, connectivity/battery labels,
//! deep-jump emission, Cairo waveform rendering, and whole-surface single-language copy purity.

use std::collections::VecDeque;

use gtk4::prelude::*;
use niridesk_design::{Rgb, validate_single_language_copy};
use niridesk_ipc::{
    ShellSurface, StudioTab, SurfaceAction, UiLocale, is_valid_studio_card_id,
};
use niridesk_sys::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, MprisPlaybackStatus, MprisTrackInfo, NetworkStatus,
    SinkInfo, StateStore, UserDesktopState, WifiAccessPoint, WifiSecurity, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};
use tokio::sync::mpsc;

use super::sample_telemetry;
use super::super::connectivity::{
    compute_wireless_batteries_signature, format_bluetooth_device_row,
    format_bluetooth_tile_subtitle, format_wifi_tile_subtitle,
};
use super::super::media_telemetry::{
    MAX_WAVEFORM_SAMPLES, clamp_curve_control_y, compute_telemetry_sample_signature,
    draw_compact_waveform, push_waveform_sample,
};
use super::super::{QuickDeckSurface, step_ring_index};
use crate::state::{ShellModel, UiEvent};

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
        level: None,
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
        level: None,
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
            level: None,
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
fn quick_deck_accordion_weak_wiring_collapses_siblings_and_releases_on_drop() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckAccordionWeakUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        deck.audio_brightness.sink_expand_btn.emit_clicked();
        assert_eq!(
            deck.expanded_section(),
            crate::state::QuickDeckSection::Audio
        );
        assert!(deck.audio_brightness.sink_revealer.reveals_child());

        deck.connectivity.wifi_expand_btn.emit_clicked();
        assert_eq!(
            deck.expanded_section(),
            crate::state::QuickDeckSection::Wifi
        );
        assert!(!deck.audio_brightness.sink_revealer.reveals_child());
        assert!(deck.connectivity.wifi_revealer.reveals_child());

        deck.connectivity.bt_expand_btn.emit_clicked();
        assert_eq!(
            deck.expanded_section(),
            crate::state::QuickDeckSection::Bluetooth
        );
        assert!(!deck.connectivity.wifi_revealer.reveals_child());

        let sink_weak = deck.audio_brightness.sink_revealer.downgrade();
        let win_weak = deck.window.downgrade();
        let win = deck.window.clone();
        drop(deck);
        win.destroy();
        drop(win);
        assert!(sink_weak.upgrade().is_none());
        assert!(win_weak.upgrade().is_none());
    });
}

#[test]
fn clamp_curve_control_y_handles_thin_heights_and_non_finite_values() {
    // Normal height preserves exact `[1.5, h - 1.5]` clamping.
    assert_eq!(clamp_curve_control_y(-5.0, 24.0), 1.5);
    assert_eq!(clamp_curve_control_y(12.0, 24.0), 12.0);
    assert_eq!(clamp_curve_control_y(30.0, 24.0), 22.5);
    assert_eq!(clamp_curve_control_y(f64::NAN, 24.0), 1.5);
    assert_eq!(clamp_curve_control_y(f64::INFINITY, 24.0), 1.5);
    assert_eq!(clamp_curve_control_y(f64::NEG_INFINITY, 24.0), 1.5);

    // Exact boundary (`h == 3.0`) and thin surfaces (`1.0 < h < 3.0`) never panic.
    assert_eq!(clamp_curve_control_y(0.0, 3.0), 1.5);
    assert_eq!(clamp_curve_control_y(9.0, 3.0), 1.5);
    assert_eq!(clamp_curve_control_y(0.0, 2.0), 1.0);
    assert_eq!(clamp_curve_control_y(2.0, 2.0), 1.0);
    assert_eq!(clamp_curve_control_y(f64::NAN, 2.0), 1.0);

    // Degenerate heights return `0.0` cleanly.
    assert_eq!(clamp_curve_control_y(5.0, 0.0), 0.0);
    assert_eq!(clamp_curve_control_y(5.0, -4.0), 0.0);
    assert_eq!(clamp_curve_control_y(5.0, f64::NAN), 0.0);
    assert_eq!(clamp_curve_control_y(5.0, f64::INFINITY), 0.0);

    // Offscreen Cairo draw at `h = 2.0` with >= 2 samples exercises the curve branch safely.
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 32, 2).unwrap();
    let cr = cairo::Context::new(&surf).unwrap();
    let mut samples = VecDeque::new();
    push_waveform_sample(&mut samples, 10.0);
    push_waveform_sample(&mut samples, 90.0);
    draw_compact_waveform(
        &cr,
        32.0,
        2.0,
        &samples,
        Rgb::new(57, 197, 187),
        Rgb::new(16, 20, 28),
        Rgb::new(90, 100, 120),
    );
}
