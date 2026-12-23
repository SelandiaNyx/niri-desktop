//! Integrated GTK4 + `ShellCoordinator` verification suite covering strict single-language
//! copy purity (`zh_CN` and `en_US`) across all 10 spatial surfaces, 4-way `DockEdge` reflow,
//! Niri-aware Studio `Mod+I` toggle lifecycle, `NotificationRuleEngine`, sibling mutual exclusion,
//! Polkit priority, mixed-media wallpaper transitions, and wireless battery HUD synchronization.
//!
//! ## What This Module Owns
//! - Offscreen GTK4 widget tree copy audit (`every_surface_widget_tree_obeys_strict_single_language_copy_in_zh_and_en`).
//! - End-to-end coordinator state/event transition tests (`four_way_dock_edge_reflow_studio_mod_i_and_notification_rules_are_exact`).
//!
//! ## Concurrency & Isolation Invariants
//! - All GTK4 widget construction runs on `crate::run_on_gtk_test_thread` with `StateStore::open_in_memory()`
//!   and `NON_UNIQUE` test application IDs so tests never touch host `~/.config` or `~/.local/state`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode, OsdPayload, PerfMode,
    RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
use niridesk_sys::{
    AiSessionManager, BluetoothAdapterInfo, BluetoothDeviceInfo, BrightnessBackend,
    BrightnessController, CpuTelemetry, DesktopAppEntry, GpuDeviceInfo, GpuEngineUtilization,
    GpuTelemetry, MemoryTelemetry, MprisPlaybackStatus, MprisTrackInfo, NetworkStatus, NiriWindow,
    NiriWindowLayout, NiriWorkspace, NewNotification, NotificationRule, NotificationRuleAction,
    NotificationRuleEngine, SinkInfo, SniIconPixmap, SniItemCategory, SniItemSnapshot,
    SniItemStatus, SniToolTip, StateStore, SystemTelemetrySnapshot, UserDesktopState,
    WifiAccessPoint, WifiSecurity, WirelessBatteryDevice, WirelessBatterySnapshot,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};
use tokio::sync::{broadcast, mpsc};

use super::ipc_dispatch::handle_ipc_request;
use super::ui_events::handle_ui_event;
use super::{STUDIO_APP_ID, ShellCoordinator, ThemeUpdateParams};
use crate::backend::BackendHandle;
use crate::notifications_dbus::{IncomingDbusNotification, OutboundNotificationSignal};
use crate::state::{BackendCommand, OmniMode, PowerActionKind, QuickDeckSection, ShellModel, UiEvent};
use crate::surfaces::ai_drawer::AiDrawerSurface;
use crate::surfaces::collect_widget_copy_strings;
use crate::surfaces::notifications::NotificationDrawerSurface;
use crate::surfaces::omniray::OmniRaySurface;
use crate::surfaces::osd::MicroOsdSurface;
use crate::surfaces::passkey::PasskeyPromptSurface;
use crate::surfaces::polkit::PolkitDialogSurface;
use crate::surfaces::power::PowerOverlaySurface;
use crate::surfaces::quick_deck::QuickDeckSurface;
use crate::surfaces::rail::SpatialRailSurface;
use crate::surfaces::toast::{ToastItem, ToastOverlaySurface};
use crate::surfaces::wallpaper::WallpaperSurface;

fn assert_surface_single_language(
    surface_name: &str,
    locale: UiLocale,
    root: &impl IsA<gtk4::Widget>,
    violations: &mut Vec<String>,
) -> usize {
    let pairs = collect_widget_copy_strings(root);
    for (widget_ctx, text) in &pairs {
        if let Err(err) = validate_single_language_copy(locale, text) {
            violations.push(format!(
                "[{surface_name} @ {}] {widget_ctx}: {err}",
                locale.as_code()
            ));
        }
    }
    pairs.len()
}

fn populate_model_fixtures_for_locale(model: &mut ShellModel, locale: UiLocale) {
    model.snapshot.locale = locale;
    model.user_state.language.ui_language = locale.as_code().to_string();
    model.desktop_apps = vec![DesktopAppEntry {
        desktop_id: "Alacritty.desktop".to_string(),
        desktop_path: PathBuf::from("/usr/share/applications/Alacritty.desktop"),
        name_en: "Alacritty Terminal".to_string(),
        name_zh: Some("Alacritty 终端".to_string()),
        generic_name: None,
        comment_en: Some("GPU-accelerated Wayland terminal".to_string()),
        comment_zh: Some("GPU 加速 Wayland 终端".to_string()),
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: "/usr/bin/alacritty".to_string(),
        exec_argv: vec!["/usr/bin/alacritty".to_string()],
        working_dir: None,
        terminal: false,
        categories: vec!["System".to_string(), "TerminalEmulator".to_string()],
        keywords: vec!["terminal".to_string()],
        startup_wm_class: Some("Alacritty".to_string()),
        prefers_dgpu: false,
    }];

    let _ = model.store.clear_unpinned_clipboard();
    let _ = model
        .store
        .record_clipboard("text/plain;charset=utf-8", b"#39C5BB", 1_700_000_000_000);

    model.niri.connected = true;
    model.niri.workspaces = vec![
        NiriWorkspace {
            id: 1,
            idx: 1,
            name: None,
            output: Some("DP-6".to_string()),
            is_urgent: false,
            is_active: true,
            is_focused: true,
            active_window_id: Some(101),
        },
        NiriWorkspace {
            id: 2,
            idx: 2,
            name: None,
            output: Some("DP-6".to_string()),
            is_urgent: false,
            is_active: false,
            is_focused: false,
            active_window_id: None,
        },
    ];
    model.niri.windows.clear();
    model.niri.windows.insert(
        101,
        NiriWindow {
            id: 101,
            title: Some(tr(locale, "Alacritty 终端", "Alacritty Terminal").to_string()),
            app_id: Some("Alacritty".to_string()),
            pid: Some(4242),
            workspace_id: Some(1),
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: NiriWindowLayout {
                pos_in_scrolling_layout: Some([1, 1]),
                tile_size: [1440.0, 900.0],
                window_size: [1440, 900],
                tile_pos_in_workspace_view: Some([0.0, 0.0]),
                window_offset_in_tile: [0.0, 0.0],
            },
            focus_timestamp: None,
        },
    );
    model.snapshot.running_window_count = 1;

    model.tray_items = vec![SniItemSnapshot {
        registered_id: ":1.88/StatusNotifierItem".to_string(),
        bus_name: ":1.88".to_string(),
        object_path: "/StatusNotifierItem".to_string(),
        interface_name: "org.kde.StatusNotifierItem".to_string(),
        id: "Fcitx5".to_string(),
        title: tr(locale, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
        category: SniItemCategory::ApplicationStatus,
        status: SniItemStatus::Active,
        icon_name: String::new(),
        icon_theme_path: None,
        icon_pixmap: Some(SniIconPixmap {
            width: 16,
            height: 16,
            rgba8: vec![0x7f; 16 * 16 * 4],
            cairo_bgra8_premultiplied: vec![0x7f; 16 * 16 * 4],
        }),
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: Some(SniToolTip {
            icon_name: String::new(),
            title: tr(locale, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
            description: tr(locale, "Wayland 输入法就绪", "Wayland IME Ready").to_string(),
        }),
        menu_path: Some("/MenuBar".to_string()),
        item_is_menu: false,
        owner_pid: None,
        process_name: None,
    }];
    model.snapshot.tray_item_count = 1;

    model.audio.sinks = vec![SinkInfo {
        index: 1,
        name: "alsa_output.pci".to_string(),
        description: tr(locale, "PipeWire 主声卡", "PipeWire Primary Output").to_string(),
        volume_percent: 68,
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
        signal_percent: 92,
        security: WifiSecurity::Wpa3,
        frequency_mhz: 5180,
        active: true,
    }];
    model.bluetooth.adapter = Some(BluetoothAdapterInfo {
        object_path: "/org/bluez/hci0".to_string(),
        address: "11:22:33:44:55:66".to_string(),
        alias: "NiriDesk".to_string(),
        powered: true,
        discovering: false,
    });
    model.bluetooth.devices = vec![BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_AA".to_string(),
        address: "AA:BB:CC:DD:EE:FF".to_string(),
        name: tr(locale, "PipeWire 蓝牙耳机", "PipeWire Bluetooth Headset").to_string(),
        icon: "audio-headphones-symbolic".to_string(),
        paired: true,
        trusted: true,
        connected: true,
        battery_percent: Some(88),
    }];
    model.wireless_batteries = WirelessBatterySnapshot {
        devices: vec![
            WirelessBatteryDevice {
                id: "fixture-low-headset".to_string(),
                name: tr(locale, "BlueZ 无线耳机", "BlueZ Wireless Headset").to_string(),
                kind: WirelessDeviceKind::Headset,
                source: WirelessBatterySource::BluezBattery1,
                percent: Some(18),
                charging_state: WirelessChargingState::Discharging,
                needs_udev_permission: false,
                dev_path: None,
                vid_pid: None,
                mac_address: Some("AA:BB:CC:DD:EE:FF".to_string()),
            },
            WirelessBatteryDevice {
                id: "fixture-charging-mouse".to_string(),
                name: tr(locale, "Razer 无线鼠标", "Razer Wireless Mouse").to_string(),
                kind: WirelessDeviceKind::Mouse,
                source: WirelessBatterySource::RazerHidraw,
                percent: Some(82),
                charging_state: WirelessChargingState::Charging,
                needs_udev_permission: false,
                dev_path: Some("/dev/hidraw3".to_string()),
                vid_pid: Some("1532:00b2".to_string()),
                mac_address: None,
            },
            WirelessBatteryDevice {
                id: "fixture-perm-kbd".to_string(),
                name: tr(locale, "HID 无线键盘", "HID Wireless Keyboard").to_string(),
                kind: WirelessDeviceKind::Keyboard,
                source: WirelessBatterySource::RazerHidraw,
                percent: None,
                charging_state: WirelessChargingState::Unknown,
                needs_udev_permission: true,
                dev_path: Some("/dev/hidraw4".to_string()),
                vid_pid: Some("1532:0200".to_string()),
                mac_address: None,
            },
        ],
        unreported_peripherals: Vec::new(),
        bluez_experimental_enabled: Some(true),
        peripheral_udev_rule_installed: true,
        upower_available: true,
    };
    model.mpris = Some(MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
        player_identity: "mpv".to_string(),
        status: MprisPlaybackStatus::Playing,
        title: tr(locale, "空间空间原声", "Spatial Nocturne").to_string(),
        artist: "NiriDesk".to_string(),
        album: String::new(),
        art_url: None,
        length_us: Some(180_000_000),
        position_us: 42_000_000,
    });
    model.telemetry = Some(SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: 14.0,
            per_core_percent: vec![14.0; 4],
            cur_freq_mhz: 3800,
            min_freq_mhz: 800,
            max_freq_mhz: 5400,
            scaling_driver: "intel_pstate".to_string(),
            scaling_governor: "powersave".to_string(),
            epp: Some("balance_performance".to_string()),
            available_epp: vec!["balance_performance".to_string()],
            package_temp_c: Some(46.0),
        },
        memory: MemoryTelemetry {
            total_bytes: 32 * 1024 * 1024 * 1024,
            available_bytes: 22 * 1024 * 1024 * 1024,
            used_bytes: 10 * 1024 * 1024 * 1024,
            usage_percent: 31.2,
            swap_total_bytes: 8 * 1024 * 1024 * 1024,
            swap_free_bytes: 8 * 1024 * 1024 * 1024,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus: vec![GpuTelemetry {
            info: GpuDeviceInfo {
                card_name: "card1".to_string(),
                sysfs_card_path: PathBuf::from("/sys/class/drm/card1"),
                sysfs_device_path: PathBuf::from("/sys/class/drm/card1/device"),
                render_node: Some(PathBuf::from("/dev/dri/renderD128")),
                pci_bdf: "0000:00:02.0".to_string(),
                vendor_id: "0x8086".to_string(),
                device_id: "0xe20b".to_string(),
                driver: "xe".to_string(),
                model_name: "Intel Arc B580".to_string(),
                has_connected_display: true,
            },
            runtime_suspended: false,
            busy_percent: 22.0,
            engines: GpuEngineUtilization {
                render_3d_percent: 22.0,
                video_decode_percent: 0.0,
                video_enhance_percent: 0.0,
                copy_percent: 0.0,
                compute_percent: 0.0,
            },
            vram_total_bytes: 12 * 1024 * 1024 * 1024,
            vram_used_bytes: 2 * 1024 * 1024 * 1024,
            sysmem_used_bytes: 0,
            act_freq_mhz: 2400,
            cur_freq_mhz: 2400,
            max_freq_mhz: 2850,
            power_profile: None,
            power_watts: Some(38.0),
            power_cap_watts: Some(190.0),
            pkg_temp_c: Some(48.0),
            vram_temp_c: Some(50.0),
            fan_rpm: Some(0),
        }],
        network: niridesk_sys::NetworkTelemetry {
            interface: Some("enp5s0".to_string()),
            ipv4: Some("192.168.1.24".to_string()),
            rx_bytes_per_sec: 1_250_000,
            tx_bytes_per_sec: 48_000,
        },
    });

    model.snapshot.perf_mode = PerfMode::Gaming;
    model.snapshot.idle_inhibited = true;
    model.snapshot.recording_active = true;
    model.recording_elapsed_ms = 65_000;
    model.omni_data_gen = model.omni_data_gen.wrapping_add(1);
}

#[test]
fn every_surface_widget_tree_obeys_strict_single_language_copy_in_zh_and_en() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.CopyAudit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>)
            .expect("register offscreen GTK4 test app");

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        populate_model_fixtures_for_locale(&mut model, UiLocale::ZhCn);

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();

        let wallpaper = WallpaperSurface::new(&app, &model);
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx.clone());
        let quick_deck = QuickDeckSurface::new(&app, &model, ui_tx.clone());
        let omniray = OmniRaySurface::new(&app, &model, ui_tx.clone());
        let notif_drawer = NotificationDrawerSurface::new(&app, &model, ui_tx.clone());
        let ai_drawer = AiDrawerSurface::new(&app, &model, ui_tx.clone());
        let toast = ToastOverlaySurface::new(&app, model.ephemeral, model.locale(), ui_tx.clone());
        let osd = MicroOsdSurface::new(&app, true, model.locale(), ui_tx.clone());
        let power = PowerOverlaySurface::new(&app, &model, ui_tx.clone());
        let polkit = PolkitDialogSurface::new(&app, &model, ui_tx.clone());
        let passkey = PasskeyPromptSurface::new(&app, &model, ui_tx);

        let mut violations = Vec::new();
        let mut audited_strings = 0usize;

        // Walk all 10 surfaces across BOTH `ZhCn` -> `EnUs` -> `ZhCn` live switches!
        for locale in [UiLocale::ZhCn, UiLocale::EnUs, UiLocale::ZhCn] {
            populate_model_fixtures_for_locale(&mut model, locale);

            wallpaper.set_locale(locale);
            audited_strings += assert_surface_single_language(
                "Wallpaper",
                locale,
                &wallpaper.window,
                &mut violations,
            );

            // Audit SpatialRail across ALL 5 islands in BOTH `FloatingIslands` and `UnifiedSpine`
            // modes and BOTH vertical (`Left`) and horizontal (`Top`) layouts!
            for style in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
                model.snapshot.rail_style = style;
                for edge in [DockEdge::Left, DockEdge::Top] {
                    model.snapshot.rail_edge = edge;
                    rail.apply_geometry_and_edge(&model, false);
                    rail.sync_from_model(&model);
                    let pairs = rail.collect_copy_strings();
                    for (widget_ctx, text) in &pairs {
                        if let Err(err) = validate_single_language_copy(locale, text) {
                            violations.push(format!(
                                "[SpatialRail({style:?}/{edge:?}) @ {}] {widget_ctx}: {err}",
                                locale.as_code()
                            ));
                        }
                    }
                    audited_strings += pairs.len();
                }
            }
            model.snapshot.rail_style = RailStyle::FloatingIslands;

            quick_deck.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "QuickDeck",
                locale,
                &quick_deck.window,
                &mut violations,
            );

            // Audit Omni-Ray across all 4 modes + math & hex-color expressions
            for omni_mode in OmniMode::ALL {
                omniray.set_mode_and_reset_query(omni_mode, true);
                match omni_mode {
                    OmniMode::Calc => {
                        for expr in ["3840/1.25", "#39C5BB"] {
                            omniray.set_query(expr, &model);
                            audited_strings += assert_surface_single_language(
                                "OmniRay(Calc)",
                                locale,
                                &omniray.window,
                                &mut violations,
                            );
                        }
                    }
                    _ => {
                        omniray.refresh_results(&model);
                        audited_strings += assert_surface_single_language(
                            &format!("OmniRay({omni_mode:?})"),
                            locale,
                            &omniray.window,
                            &mut violations,
                        );
                    }
                }
            }
            // Audit Omni-Ray in `>` Command & Settings Palette mode (all OS Actions + Studio Settings!)
            omniray.set_mode_and_reset_query(OmniMode::Apps, true);
            for palette_q in [">", ">net-vpn", ">锁屏"] {
                omniray.set_query(palette_q, &model);
                audited_strings += assert_surface_single_language(
                    &format!("OmniRay({palette_q})"),
                    locale,
                    &omniray.window,
                    &mut violations,
                );
            }

            // Audit Notification Drawer in BOTH empty state AND populated card state + DND
            let _ = model.store.clear_notifications();
            model.snapshot.unread_notifications = 0;
            model.snapshot.dnd_enabled = false;
            notif_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "NotificationDrawer(empty)",
                locale,
                &notif_drawer.window,
                &mut violations,
            );

            let _ = model.store.insert_notification(&NewNotification {
                external_id: Some(7),
                app_name: "NiriDesk".to_string(),
                app_icon: "dialog-information-symbolic".to_string(),
                summary: tr(locale, "系统更新检查完成", "System update check finished")
                    .to_string(),
                body: tr(
                    locale,
                    "Niri 与 PipeWire 状态正常",
                    "Niri and PipeWire services are healthy",
                )
                .to_string(),
                category: "system".to_string(),
                urgency: 2,
                actions: vec![(
                    "default".to_string(),
                    tr(locale, "查看详情", "View Details").to_string(),
                )],
                timestamp_ms: 1_700_000_000_000,
                read: false,
            });
            model.snapshot.unread_notifications = 1;
            model.snapshot.dnd_enabled = true;
            notif_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "NotificationDrawer(cards+dnd)",
                locale,
                &notif_drawer.window,
                &mut violations,
            );

            // Audit AI Drawer in BOTH empty welcome state AND multi-turn code-block conversation + expanded config
            if let Some(prev_cid) = ai_drawer.active_conversation_id() {
                let _ = AiSessionManager::new(&model.store).delete_conversation(&prev_cid);
            }
            ai_drawer.set_active_conversation_id(None);
            ai_drawer.set_config_expanded(true);
            ai_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "AiDrawer(empty+config)",
                locale,
                &ai_drawer.window,
                &mut violations,
            );

            let profile = model
                .ai_workspace
                .active_profile_entry()
                .cloned()
                .unwrap();
            let mgr = AiSessionManager::new(&model.store);
            let conv = mgr
                .create_conversation(&profile, tr(locale, "新对话", "New Chat"))
                .unwrap();
            let _ = mgr.record_user_prompt(
                &conv.id,
                tr(
                    locale,
                    "如何查看 Niri 配置文件 config.kdl？",
                    "How do I inspect Niri config.kdl?",
                ),
            );
            let _ = mgr.record_assistant_reply(
                &conv.id,
                tr(
                    locale,
                    "可读取 Niri 配置文件 config.kdl：\n```\n/etc/os-release\n```",
                    "Inspect Niri config.kdl here:\n```\n/etc/os-release\n```",
                ),
            );
            ai_drawer.set_active_conversation_id(Some(conv.id.clone()));
            ai_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "AiDrawer(messages+code)",
                locale,
                &ai_drawer.window,
                &mut violations,
            );
            let _ = mgr.delete_conversation(&conv.id);

            // Audit Toast Overlay with active notification banner
            toast.set_locale(locale);
            toast.load_items_offscreen(vec![ToastItem {
                db_id: 1,
                external_id: 1,
                app_name: "NiriDesk".to_string(),
                summary: tr(locale, "蓝牙耳机已连接", "Bluetooth headset connected")
                    .to_string(),
                body: tr(locale, "PipeWire 音频通道已就绪", "PipeWire audio channel ready")
                    .to_string(),
                urgency: 1,
                actions: vec![(
                    "default".to_string(),
                    tr(locale, "打开", "Open").to_string(),
                )],
                remaining_ms: 4000,
                sticky_critical: false,
            }]);
            audited_strings += assert_surface_single_language(
                "ToastOverlay",
                locale,
                &toast.window,
                &mut violations,
            );

            // Audit Micro-OSD across all 9 OsdPayload variants (keeping window hidden offscreen)
            osd.set_locale(locale);
            for payload in [
                OsdPayload::Volume {
                    percent: 72,
                    muted: false,
                    device_label: None,
                },
                OsdPayload::Volume {
                    percent: 72,
                    muted: true,
                    device_label: None,
                },
                OsdPayload::MicMute { muted: true },
                OsdPayload::MicMute { muted: false },
                OsdPayload::Brightness {
                    percent: 85,
                    output_name: None,
                },
                OsdPayload::PerformanceMode {
                    mode: PerfMode::Gaming,
                    auto_enabled: true,
                },
                OsdPayload::IdleInhibit { active: true },
                OsdPayload::DoNotDisturb { enabled: true },
                OsdPayload::WallpaperChanged {
                    path: "/usr/share/backgrounds/niridesk.png".to_string(),
                },
                OsdPayload::MediaPlayback {
                    title: tr(locale, "空间原声", "Nocturne").to_string(),
                    artist: "NiriDesk".to_string(),
                    playing: true,
                },
                OsdPayload::Custom {
                    icon: "color-swatch:#39C5BB".to_string(),
                    label: "#39C5BB".to_string(),
                    progress: Some(0.5),
                },
            ] {
                osd.show_payload(&payload);
                osd.window.set_visible(false);
                audited_strings += assert_surface_single_language(
                    "MicroOsd",
                    locale,
                    &osd.window,
                    &mut violations,
                );
            }

            // Audit Power Overlay in BOTH default state AND 2-step confirmation state
            power.set_locale(locale);
            power.reset_state();
            audited_strings += assert_surface_single_language(
                "PowerOverlay(normal)",
                locale,
                &power.window,
                &mut violations,
            );
            power.set_confirming_action(Some(PowerActionKind::PowerOff));
            audited_strings += assert_surface_single_language(
                "PowerOverlay(confirming)",
                locale,
                &power.window,
                &mut violations,
            );

            // Audit Polkit Dialog
            polkit.set_locale(locale);
            audited_strings += assert_surface_single_language(
                "PolkitDialog",
                locale,
                &polkit.window,
                &mut violations,
            );

            // Audit Passkey Verification Prompt
            passkey.set_locale(locale);
            audited_strings += assert_surface_single_language(
                "PasskeyPrompt",
                locale,
                &passkey.window,
                &mut violations,
            );
        }

        assert!(
            audited_strings >= 500,
            "expected to walk >=500 widget copy strings, walked {audited_strings}"
        );
        assert!(
            violations.is_empty(),
            "found {} single-language UI copy violation(s):\n{}",
            violations.len(),
            violations.join("\n")
        );
    });
}

#[test]
fn four_way_dock_edge_reflow_studio_mod_i_and_notification_rules_are_exact() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.UnitLifecycle")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_visible = false;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, mut notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(64);

        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        // 1. Verify 4-way DockEdge instant orientation & clock layout flip
        for (edge, expect_horiz) in [
            (DockEdge::Left, false),
            (DockEdge::Top, true),
            (DockEdge::Right, false),
            (DockEdge::Bottom, true),
        ] {
            handle_ui_event(&coord, UiEvent::SetDockEdge(edge));
            let guard = coord.borrow();
            assert_eq!(guard.model.snapshot.rail_edge, edge);
            assert!(guard.rail.has_edge_class(edge));
            assert_eq!(
                guard.rail.root_orientation(),
                if expect_horiz {
                    gtk4::Orientation::Horizontal
                } else {
                    gtk4::Orientation::Vertical
                }
            );
            assert_eq!(guard.rail.is_inline_clock_visible(), expect_horiz);
        }

        // 1b. Verify live `SetRailStyle` switching between `FloatingIslands` and `UnifiedSpine`
        //     plus independent telemetry island toggle without breaking widget integrity.
        handle_ui_event(
            &coord,
            UiEvent::SetRailStyle {
                style: RailStyle::UnifiedSpine,
                show_telemetry: Some(false),
            },
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.model.snapshot.rail_style, RailStyle::UnifiedSpine);
            assert!(!guard.model.snapshot.rail_show_telemetry);
            assert_eq!(guard.rail.rail_style(), RailStyle::UnifiedSpine);
            assert!(guard.rail.island_should_be_visible("niridesk-rail"));
            assert!(!guard.rail.island_should_be_visible("niridesk-rail-center"));
            assert!(!guard.rail.island_should_be_visible("niridesk-rail-telemetry"));
        }
        handle_ui_event(
            &coord,
            UiEvent::SetRailStyle {
                style: RailStyle::FloatingIslands,
                show_telemetry: Some(true),
            },
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.model.snapshot.rail_style, RailStyle::FloatingIslands);
            assert!(guard.model.snapshot.rail_show_telemetry);
            assert_eq!(guard.rail.rail_style(), RailStyle::FloatingIslands);
            assert!(guard.rail.island_should_be_visible("niridesk-rail"));
            assert!(guard.rail.island_should_be_visible("niridesk-rail-center"));
            assert!(guard.rail.island_should_be_visible("niridesk-rail-telemetry"));
            assert!(guard.rail.island_should_be_visible("niridesk-rail-end"));
        }

        // 2. Verify non-ephemeral `Mod+I` Studio single-press open/focus/tab-switch/close + exit reaper!
        {
            let mut guard = coord.borrow_mut();
            guard.model.ephemeral = false;
            guard.model.niri.connected = true;
            guard.model.niri.windows.clear();
        }
        while cmd_rx.try_recv().is_ok() {}

        // Press 1 when absent on Niri -> ALWAYS opens immediately!
        let vis1 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis1);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudio(None))
        ));

        // Studio closes via `X` / `Esc` -> `StudioProcessExited` clears stale open flag immediately!
        handle_ui_event(&coord, UiEvent::StudioProcessExited { pid: Some(9001) });
        assert!(
            !coord
                .borrow()
                .open_interactive
                .contains("niridesk-studio")
        );

        // Next single press of `Mod+I` opens Studio on the 1st press!
        let vis2 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis2);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudio(None))
        ));

        // Simulate Studio window present on Niri but UNFOCUSED -> `Mod+I` focuses it!
        coord.borrow_mut().model.niri.windows.insert(
            555,
            NiriWindow {
                id: 555,
                title: Some("NiriDesk Studio".to_string()),
                app_id: Some(STUDIO_APP_ID.to_string()),
                pid: Some(9002),
                workspace_id: Some(1),
                is_focused: false,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout::default(),
                focus_timestamp: None,
            },
        );
        let vis3 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis3);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(555))
        ));

        // Simulate Studio window FOCUSED -> `Studio(Some(tab))` switches tab & keeps open,
        // while `Studio(None)` closes cleanly!
        coord
            .borrow_mut()
            .model
            .niri
            .windows
            .get_mut(&555)
            .unwrap()
            .is_focused = true;
        let vis4 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(Some(StudioTab::NetworkBluetooth)),
            SurfaceAction::Toggle,
            true,
        );
        assert!(vis4);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudio(Some(StudioTab::NetworkBluetooth)))
        ));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(555))
        ));

        let vis5 = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Studio(None),
            SurfaceAction::Toggle,
            true,
        );
        assert!(!vis5);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::CloseWindow(555))
        ));
        // Graceful Niri window close: must NOT immediately SIGKILL via `CloseStudio` while window exists.
        assert!(cmd_rx.try_recv().is_err());

        // Restore ephemeral flag before testing NotificationRuleEngine
        {
            let mut guard = coord.borrow_mut();
            guard.model.ephemeral = true;
            guard.model.notif_rules = NotificationRuleEngine::new(vec![
                NotificationRule {
                    id: "ignore-spam".to_string(),
                    name: "Ignore spam".to_string(),
                    enabled: true,
                    app_name_regex: Some("^SpamApp$".to_string()),
                    summary_regex: None,
                    body_regex: None,
                    category_regex: None,
                    desktop_entry_regex: None,
                    urgency_regex: None,
                    action: NotificationRuleAction::IgnoreCompletely,
                },
                NotificationRule {
                    id: "mute-chat".to_string(),
                    name: "Mute chat".to_string(),
                    enabled: true,
                    app_name_regex: Some("^QuietChat$".to_string()),
                    summary_regex: None,
                    body_regex: None,
                    category_regex: None,
                    desktop_entry_regex: None,
                    urgency_regex: None,
                    action: NotificationRuleAction::MuteToDrawer,
                },
                NotificationRule {
                    id: "force-crit".to_string(),
                    name: "Force critical".to_string(),
                    enabled: true,
                    app_name_regex: Some("^UrgentBot$".to_string()),
                    summary_regex: None,
                    body_regex: None,
                    category_regex: None,
                    desktop_entry_regex: None,
                    urgency_regex: None,
                    action: NotificationRuleAction::OverrideUrgency(2),
                },
            ]);
            let _ = guard.model.store.clear_notifications();
            guard.model.snapshot.unread_notifications = 0;
            guard.toast.clear_all();
            guard.toast.window.set_visible(false);

            // Ignored notification is neither archived nor shown as Toast
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "SpamApp".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "Ignored".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                101,
                true,
            );
            assert_eq!(guard.model.snapshot.unread_notifications, 0);
            assert!(!guard.toast.is_active());

            // MutePopup notification archives to drawer (unread == 1) without popping Toast!
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "QuietChat".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "Archived silently".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                102,
                true,
            );
            assert_eq!(guard.model.snapshot.unread_notifications, 1);
            assert!(!guard.toast.is_active());

            // OverrideUrgency(2) upgrades urgency from 0 -> 2 in SQLite store!
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "UrgentBot".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "Upgraded alert".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 0,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                103,
                false,
            );
            let latest = guard.model.store.list_notifications(1, false).unwrap();
            assert_eq!(latest[0].urgency, 2);
        }

        // 3. Verify `sync_tag` map pruning on DismissNotification, `SetOmniMode` idempotency,
        //    `AiNewConversation` clearing `active_ai_request_id`, and `SetWallpaper` seq bump!
        {
            let mut guard = coord.borrow_mut();
            guard.model.sync_tag_to_ext_id.clear();
            guard.model.ext_id_to_db_id.clear();
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "Vol".to_string(),
                    replaces_id: 0,
                    sync_tag: Some("vol-osd".to_string()),
                    app_icon: String::new(),
                    summary: "Volume 50%".to_string(),
                    body: String::new(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 2000,
                },
                42,
                false,
            );
            assert_eq!(guard.model.sync_tag_to_ext_id.get("vol-osd"), Some(&42));
            let db_id = *guard.model.ext_id_to_db_id.get(&42).unwrap();
            drop(guard);

            handle_ui_event(
                &coord,
                UiEvent::DismissNotification {
                    db_id,
                    external_id: Some(42),
                    reason: crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                },
            );
            assert!(!coord.borrow().model.ext_id_to_db_id.contains_key(&42));
            assert!(!coord.borrow().model.sync_tag_to_ext_id.contains_key("vol-osd"));
        }

        // Clicking active Omni-Ray mode chip (`SetOmniMode`) keeps Omni-Ray open!
        handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Clipboard));
        assert!(coord.borrow().is_omniray_open());
        assert_eq!(coord.borrow().omniray.current_mode(), OmniMode::Clipboard);

        // `AiNewConversation` clears `active_ai_request_id`
        coord.borrow_mut().active_ai_request_id = Some(99);
        handle_ui_event(&coord, UiEvent::AiNewConversation);
        assert_eq!(coord.borrow().active_ai_request_id, None);

        // `SetWallpaper` bumps `niridesk-wallpaper` unmap sequence
        let seq_before = coord
            .borrow()
            .surface_unmap_seq
            .get("niridesk-wallpaper")
            .copied()
            .unwrap_or(0);
        handle_ui_event(&coord, UiEvent::SetWallpaper("/nonexistent/wp.png".to_string()));
        let seq_after = coord
            .borrow()
            .surface_unmap_seq
            .get("niridesk-wallpaper")
            .copied()
            .unwrap_or(0);
        assert!(seq_after > seq_before);

        // 4. Verify Wave 3B-1: sibling overlay mutual exclusion, QuickDeck section expansion,
        //    slider sync preserving expanders, Polkit priority, and `EyeCareMode` CSS cache key!
        handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());

        handle_ui_event(&coord, UiEvent::OpenQuickDeck(QuickDeckSection::Wifi));
        assert!(coord.borrow().is_quick_deck_open());
        assert!(!coord.borrow().is_omniray_open());
        assert_eq!(
            coord.borrow().quick_deck.expanded_section(),
            QuickDeckSection::Wifi
        );
        assert!(coord.borrow().model.wifi_scanning);

        // Dragging volume updates slider without collapsing expanded Wi-Fi section
        handle_ui_event(&coord, UiEvent::SetVolumePercent(77));
        assert_eq!(coord.borrow().model.snapshot.audio_volume_percent, 77);
        assert_eq!(
            coord.borrow().quick_deck.expanded_section(),
            QuickDeckSection::Wifi
        );

        // Opening Notifications closes QuickDeck
        let notif_open = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::Notifications,
            SurfaceAction::Open,
            false,
        );
        assert!(notif_open);
        assert!(!coord.borrow().is_quick_deck_open());

        // Polkit stays open when non-modal overlay opens
        handle_ui_event(
            &coord,
            UiEvent::PolkitPromptRequested(niridesk_sys::PolkitAuthPrompt {
                cookie: "wave3b1-cookie".to_string(),
                action_id: "org.freedesktop.policykit.exec".to_string(),
                message: "Authenticate".to_string(),
                icon_name: String::new(),
                details: HashMap::new(),
                candidate_users: vec!["testuser".to_string()],
                default_user: "testuser".to_string(),
            }),
        );
        assert!(coord.borrow().is_polkit_open());
        handle_ui_event(&coord, UiEvent::OpenOmni(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        assert!(coord.borrow().is_polkit_open());

        // `css_cache` starts lazy (1 active provider), grows on theme change, and caps at LRU(2)
        let cache_before = coord.borrow().css_cache.len();
        assert_eq!(cache_before, 1);
        coord
            .borrow_mut()
            .apply_theme_and_settings_live(ThemeUpdateParams {
                eye_care: Some("standard".to_string()),
                ..ThemeUpdateParams::default()
            })
            .unwrap();
        assert!(coord.borrow().css_cache.len() > cache_before);
        assert_eq!(coord.borrow().css_cache.len(), 2);
        let first_provider = coord.borrow().css_provider.clone();
        coord
            .borrow_mut()
            .apply_theme_and_settings_live(ThemeUpdateParams {
                dark: Some(false),
                ..ThemeUpdateParams::default()
            })
            .unwrap();
        assert!(
            coord.borrow().css_cache.len() <= super::theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES,
            "dynamic CSS provider cache must stay bounded at MAX_DYNAMIC_CSS_CACHE_ENTRIES ({})",
            super::theme_engine::MAX_DYNAMIC_CSS_CACHE_ENTRIES
        );
        // Switching back to the prior polarity hits the expanded LRU cache with zero reparse.
        coord
            .borrow_mut()
            .apply_theme_and_settings_live(ThemeUpdateParams {
                dark: Some(true),
                ..ThemeUpdateParams::default()
            })
            .unwrap();
        assert_eq!(coord.borrow().css_provider, first_provider);

        // 5. Verify Wave 3B-2: Toast expiry (`Expired`) + Drawer dismissal (`DismissedByUser`)
        //    emits D-Bus `NotificationClosed` exactly ONCE!
        while notif_sig_rx.try_recv().is_ok() {}
        {
            let mut guard = coord.borrow_mut();
            guard.ingest_notification(
                IncomingDbusNotification {
                    app_name: "Mail".to_string(),
                    replaces_id: 0,
                    sync_tag: None,
                    app_icon: String::new(),
                    summary: "New message".to_string(),
                    body: "Body".to_string(),
                    category: String::new(),
                    desktop_entry: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    expire_timeout_ms: 3000,
                },
                701,
                false,
            );
        }
        let archived_db_id = *coord.borrow().model.ext_id_to_db_id.get(&701).unwrap();
        // Toast expires (`db_id: -1`) -> emits `Expired` once
        handle_ui_event(
            &coord,
            UiEvent::DismissNotification {
                db_id: -1,
                external_id: Some(701),
                reason: crate::notifications_dbus::NotificationCloseReason::Expired,
            },
        );
        assert!(matches!(
            notif_sig_rx.try_recv(),
            Ok(OutboundNotificationSignal::Closed {
                id: 701,
                reason: crate::notifications_dbus::NotificationCloseReason::Expired
            })
        ));
        // Subsequent Drawer dismissal -> deletes DB row without duplicate D-Bus signal
        handle_ui_event(
            &coord,
            UiEvent::DismissNotification {
                db_id: archived_db_id,
                external_id: Some(701),
                reason: crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
            },
        );
        assert!(notif_sig_rx.try_recv().is_err());

        // Verify mixed-media wallpaper transitions (`external_active = true -> false`) and
        // `MonitorsChanged` guard + dynamic `DesktopAppsUpdated` cache/generation updates.
        handle_ui_event(
            &coord,
            UiEvent::WallpaperBackdropUpdated {
                image_path: None,
                external_active: true,
                fallback_notice: None,
            },
        );
        assert!(coord.borrow().wallpaper_external_active);
        coord.borrow_mut().wallpaper.suspend_for_external();
        assert!(!coord.borrow().wallpaper.window.is_visible());
        assert!(!coord.borrow().wallpaper.has_active_paintable());

        // Hotplug / DPMS wake while external renderer owns background must NOT re-map ours.
        handle_ui_event(&coord, UiEvent::MonitorsChanged);
        assert!(!coord.borrow().wallpaper.window.is_visible());

        // Switching back from external renderer (`external_active = false`) remaps cleanly
        // with an active non-blank paintable.
        handle_ui_event(
            &coord,
            UiEvent::WallpaperBackdropUpdated {
                image_path: None,
                external_active: false,
                fallback_notice: None,
            },
        );
        assert!(!coord.borrow().wallpaper_external_active);
        assert!(coord.borrow().wallpaper.window.is_visible());
        assert!(coord.borrow().wallpaper.has_active_paintable());
        coord.borrow().wallpaper.window.set_visible(false);

        let prev_app_gen = coord.borrow().model.desktop_apps_gen;
        let prev_omni_gen = coord.borrow().model.omni_data_gen;
        handle_ui_event(
            &coord,
            UiEvent::DesktopAppsUpdated(vec![DesktopAppEntry {
                desktop_id: "new-pkg.desktop".to_string(),
                desktop_path: PathBuf::from("/usr/share/applications/new-pkg.desktop"),
                name_en: "NewPkg".to_string(),
                name_zh: Some("新应用".to_string()),
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("application-x-executable".to_string()),
                exec_raw: "new-pkg".to_string(),
                exec_argv: vec!["new-pkg".to_string()],
                working_dir: None,
                categories: vec!["Utility".to_string()],
                keywords: Vec::new(),
                startup_wm_class: None,
                terminal: false,
                prefers_dgpu: false,
            }]),
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.model.desktop_apps.len(), 1);
            assert_eq!(guard.model.desktop_apps_gen, prev_app_gen + 1);
            assert_eq!(guard.model.omni_data_gen, prev_omni_gen + 1);
        }

        // 6. Verify `UiEvent::WirelessBatteriesUpdated` updates model, rail, and QuickDeck!
        let wb_snap = WirelessBatterySnapshot {
            devices: vec![WirelessBatteryDevice {
                id: "razer-da".to_string(),
                name: "Razer 无线鼠标".to_string(),
                kind: WirelessDeviceKind::Mouse,
                source: WirelessBatterySource::RazerHidraw,
                percent: Some(45),
                charging_state: WirelessChargingState::Discharging,
                needs_udev_permission: false,
                dev_path: Some("/dev/hidraw2".to_string()),
                vid_pid: Some("1532:00b2".to_string()),
                mac_address: None,
            }],
            unreported_peripherals: Vec::new(),
            bluez_experimental_enabled: Some(true),
            peripheral_udev_rule_installed: true,
            upower_available: true,
        };
        handle_ui_event(&coord, UiEvent::WirelessBatteriesUpdated(wb_snap.clone()));
        assert_eq!(coord.borrow().model.wireless_batteries, wb_snap);
        handle_ui_event(&coord, UiEvent::RefreshWirelessBatteries);

        handle_ui_event(
            &coord,
            UiEvent::WirelessBatteriesUpdated(WirelessBatterySnapshot::default()),
        );
        assert!(coord.borrow().model.wireless_batteries.devices.is_empty());

        // 7. Verify Wave 5 Track 4: `OpenStudioCard` IPC dispatch, validation, Niri focus routing,
        //    and Omni-Ray `UiEvent::OpenStudioCard` closing Omni-Ray cleanly!
        while cmd_rx.try_recv().is_ok() {}
        {
            let mut guard = coord.borrow_mut();
            guard.model.ephemeral = false;
            guard.model.niri.connected = true;
            guard.model.niri.windows.clear();
        }
        let resp_ok = handle_ipc_request(
            &coord,
            DaemonRequest::OpenStudioCard {
                tab: StudioTab::PerformanceGaming,
                card_id: "perf-scx-silicon".to_string(),
            },
        );
        assert_eq!(
            resp_ok,
            DaemonResponse::SurfaceState {
                surface: "niridesk-studio".to_string(),
                visible: true,
            }
        );
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudioCard {
                tab: StudioTab::PerformanceGaming,
                ref card_id
            }) if card_id == "perf-scx-silicon"
        ));

        let resp_bad = handle_ipc_request(
            &coord,
            DaemonRequest::OpenStudioCard {
                tab: StudioTab::Home,
                card_id: "INVALID/ID".to_string(),
            },
        );
        assert!(matches!(
            resp_bad,
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            }
        ));
        assert!(cmd_rx.try_recv().is_err());

        // When Studio window is open on Niri, OpenStudioCard also emits FocusWindow
        coord.borrow_mut().model.niri.windows.insert(
            777,
            NiriWindow {
                id: 777,
                title: Some("NiriDesk Studio".to_string()),
                app_id: Some(STUDIO_APP_ID.to_string()),
                pid: Some(9010),
                workspace_id: Some(1),
                is_focused: false,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout::default(),
                focus_timestamp: None,
            },
        );
        handle_ui_event(&coord, UiEvent::SetOmniMode(OmniMode::Apps));
        assert!(coord.borrow().is_omniray_open());
        handle_ui_event(
            &coord,
            UiEvent::OpenStudioCard {
                tab: StudioTab::NetworkRemote,
                card_id: "net-vpn".to_string(),
            },
        );
        assert!(!coord.borrow().is_omniray_open());
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudioCard {
                tab: StudioTab::NetworkRemote,
                ref card_id
            }) if card_id == "net-vpn"
        ));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(777))
        ));
        assert!(cmd_rx.try_recv().is_err());

        // QuickDeck deep-jump (plus Studio on another Niri workspace) must retire QuickDeck
        // frame-clock-safely (`has_pending_unmap`) AND synchronously clear `pending_kb_modes`
        // BEFORE dispatching `OpenStudioCard` -> `FocusWindow`.
        coord
            .borrow_mut()
            .model
            .niri
            .windows
            .get_mut(&777)
            .unwrap()
            .workspace_id = Some(3);
        coord.borrow_mut().model.snapshot.active_workspace_id = Some(1);
        assert!(ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::QuickDeck,
            SurfaceAction::Open,
            false,
        ));
        assert!(coord.borrow().is_quick_deck_open());
        while cmd_rx.try_recv().is_ok() {}
        handle_ui_event(
            &coord,
            UiEvent::OpenStudioCard {
                tab: StudioTab::AudioCapture,
                card_id: "audio-master".to_string(),
            },
        );
        assert!(!coord.borrow().is_quick_deck_open());
        assert!(coord.borrow().has_pending_unmap("niridesk-deck"));
        assert!(coord.borrow().pending_kb_modes.is_empty());
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::OpenStudioCard {
                tab: StudioTab::AudioCapture,
                ref card_id
            }) if card_id == "audio-master"
        ));
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::FocusWindow(777))
        ));

        coord.borrow_mut().model.ephemeral = true;

        // 8. Verify `MonkeyAction::HealthMetrics` preserves active deferred unmaps without
        //    force-bumping `surface_unmap_seq` or mid-frame unmapping closed surfaces.
        assert!(ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::AiDrawer,
            SurfaceAction::Open,
            false,
        ));
        assert!(!ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::AiDrawer,
            SurfaceAction::Close,
            false,
        ));
        let seq_after_close = coord
            .borrow()
            .surface_unmap_seq
            .get("niridesk-ai")
            .copied()
            .unwrap();
        assert!(coord.borrow().has_pending_unmap("niridesk-ai"));
        let health_resp = super::ipc_dispatch::handle_ipc_request(
            &coord,
            niridesk_ipc::DaemonRequest::MonkeyProbe(niridesk_ipc::MonkeyAction::HealthMetrics),
        );
        assert!(matches!(
            health_resp,
            niridesk_ipc::DaemonResponse::MonkeyReport(ref rep) if rep.ok
        ));
        assert_eq!(
            coord.borrow().surface_unmap_seq.get("niridesk-ai").copied(),
            Some(seq_after_close),
            "HealthMetrics must not cancel/overwrite an active deferred unmap"
        );
        assert!(coord.borrow().has_pending_unmap("niridesk-ai"));
    });
}

#[test]
fn wallpaper_color_extraction_race_guard_discards_stale_gen_and_path() {
    use super::domain_pipelines::is_stale_wallpaper_color_result;

    // Matching generation and path is accepted.
    assert!(!is_stale_wallpaper_color_result(
        5,
        Some("/walls/new.png"),
        Some("/walls/new.png"),
        Some(5),
        "/walls/new.png",
    ));
    // Older generation from a slower background worker is rejected even if path somehow repeats.
    assert!(is_stale_wallpaper_color_result(
        5,
        Some("/walls/new.png"),
        Some("/walls/new.png"),
        Some(4),
        "/walls/new.png",
    ));
    // Mismatched path is rejected for both static workers and wallpaperd first-frame events.
    assert!(is_stale_wallpaper_color_result(
        5,
        Some("/walls/new.png"),
        Some("/walls/new.png"),
        Some(5),
        "/walls/old.png",
    ));
    assert!(is_stale_wallpaper_color_result(
        5,
        Some("/walls/video_b.mp4"),
        Some("/walls/video_b.mp4"),
        None,
        "/walls/video_a.mp4",
    ));
    // Video event with `generation: None` and matching path is accepted.
    assert!(!is_stale_wallpaper_color_result(
        5,
        Some("/walls/video_b.mp4"),
        Some("/walls/video_b.mp4"),
        None,
        "/walls/video_b.mp4",
    ));
}

#[test]
fn wallpaper_color_damper_suppresses_deadzone_and_snaps_on_scene_cut() {
    use niridesk_design::{ColorFieldDamper, ColorFieldDampingConfig};

    use super::domain_pipelines::step_wallpaper_color_damper;

    let mut damper = ColorFieldDamper::new(ColorFieldDampingConfig::default());

    // Empty / invalid seeds degrade safely to `None`.
    assert!(step_wallpaper_color_damper(&mut damper, &[], None, None, false, 0.2).is_none());
    assert!(
        step_wallpaper_color_damper(
            &mut damper,
            &["not-a-color".to_string()],
            None,
            None,
            false,
            0.2,
        )
        .is_none()
    );

    // First frame snaps immediately and seeds the damper.
    let first = step_wallpaper_color_damper(
        &mut damper,
        &["#39c5bb".to_string()],
        Some([0.2; 4]),
        Some(0.20),
        false,
        0.0,
    )
    .expect("first color frame");
    assert!(first.changed && first.scene_cut);
    assert_eq!(first.seed.to_hex(), "#39c5bb");

    // Tiny micro-drift within deadzone is suppressed (`changed == false`).
    let tiny = step_wallpaper_color_damper(
        &mut damper,
        &["#3ac6bc".to_string()],
        Some([0.2; 4]),
        Some(0.21),
        false,
        0.25,
    )
    .expect("tiny drift frame");
    assert!(!tiny.changed, "micro drift must be suppressed by deadzone");
    assert!(!tiny.scene_cut);

    // Non-finite and oversized dt values stay safely clamped without NaN.
    let clamped_nan = step_wallpaper_color_damper(
        &mut damper,
        &["#3ac6bc".to_string()],
        Some([0.2; 4]),
        Some(0.21),
        false,
        f64::NAN,
    )
    .expect("nan dt frame");
    assert!(!clamped_nan.changed);
    let clamped_huge = step_wallpaper_color_damper(
        &mut damper,
        &["#39c5bb".to_string()],
        Some([0.2; 4]),
        Some(0.20),
        false,
        999.0,
    )
    .expect("huge dt frame");
    assert!(!clamped_huge.changed);

    // Upstream `mean_luma` jump triggers histogram Bhattacharyya scene cut even with same seed.
    let luma_cut = step_wallpaper_color_damper(
        &mut damper,
        &["#39c5bb".to_string()],
        Some([0.92; 4]),
        Some(0.92),
        false,
        0.5,
    )
    .expect("luma jump frame");
    assert!(luma_cut.scene_cut);
    assert!(luma_cut.changed);
    assert!(luma_cut.bhattacharyya > 0.38);

    // Explicit upstream `scene_cut == true` snaps immediately even for moderate color change.
    let snap = step_wallpaper_color_damper(
        &mut damper,
        &["#e05a47".to_string()],
        Some([0.45; 4]),
        Some(0.45),
        true,
        0.05,
    )
    .expect("upstream scene cut frame");
    assert!(snap.scene_cut && snap.changed);
    assert_eq!(snap.seed.to_hex(), "#e05a47");
}

#[test]
fn wallpaper_color_persistence_and_apply_guards_skip_redundant_writes() {
    use super::domain_pipelines::{should_apply_damped_seed, should_persist_dynamic_seeds};

    let existing = vec!["#39c5bb".to_string(), "#1f6f8b".to_string()];
    assert!(!should_persist_dynamic_seeds(
        &existing,
        &["#39C5BB".to_string(), "#1F6F8B".to_string()]
    ));
    assert!(should_persist_dynamic_seeds(
        &existing,
        &["#39c5bb".to_string(), "#ff6b6b".to_string()]
    ));
    assert!(should_persist_dynamic_seeds(
        &existing,
        &["#39c5bb".to_string()]
    ));

    // Suppressed damper output never triggers live theme reload.
    assert!(!should_apply_damped_seed(Some("#e05a47"), "#e05a47", false));
    assert!(!should_apply_damped_seed(Some("#39c5bb"), "#e05a47", false));
    // Identical seed never triggers redundant live theme reload on startup/cache hit.
    assert!(!should_apply_damped_seed(Some("#39c5bb"), "#39C5BB", true));
    // Changed seed differing from active seed DOES apply.
    assert!(should_apply_damped_seed(Some("#39c5bb"), "#e05a47", true));
    assert!(should_apply_damped_seed(None, "#39c5bb", true));
}

#[test]
fn adaptive_scrim_opacity_boost_and_css_protect_dark_and_light_edges() {
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    use super::domain_pipelines::{
        MAX_ADAPTIVE_SCRIM_BOOST, adaptive_scrim_opacity_boost, generate_adaptive_scrim_css,
        permille_to_unit_f32, unit_f32_to_permille,
    };

    assert_eq!(unit_f32_to_permille(0.875), 875);
    assert_eq!(unit_f32_to_permille(f32::NAN), 0);
    assert!((permille_to_unit_f32(875) - 0.875).abs() < 1e-6);

    // Mid-tone neutral backdrop requires zero scrim boost in either polarity.
    assert_eq!(adaptive_scrim_opacity_boost([0.5; 4], true), 0.0);
    assert_eq!(adaptive_scrim_opacity_boost([0.5; 4], false), 0.0);

    // Dark mode ramps smoothly above 0.65 and caps at +0.14.
    assert_eq!(adaptive_scrim_opacity_boost([0.65; 4], true), 0.0);
    let mid_dark_boost = adaptive_scrim_opacity_boost([0.825, 0.2, 0.2, 0.2], true);
    assert!(
        (mid_dark_boost - 0.07).abs() < 0.002,
        "expected ~0.07 boost for single 0.825 bright edge, got {mid_dark_boost}"
    );
    assert!(
        (adaptive_scrim_opacity_boost([1.0; 4], true) - MAX_ADAPTIVE_SCRIM_BOOST).abs() < 1e-6
    );
    assert_eq!(
        adaptive_scrim_opacity_boost([f32::NAN, f32::INFINITY, 0.2, 0.2], true),
        0.0
    );

    // Light mode reinforces frosted backing below 0.35 and caps at +0.14.
    assert_eq!(adaptive_scrim_opacity_boost([0.35; 4], false), 0.0);
    let single_dark_boost = adaptive_scrim_opacity_boost([0.9, 0.0, 0.9, 0.9], false);
    assert!((single_dark_boost - MAX_ADAPTIVE_SCRIM_BOOST).abs() < 1e-6);
    assert_eq!(
        adaptive_scrim_opacity_boost([f32::NAN, 0.8, 0.8, 0.8], false),
        0.0
    );

    // Pure GTK 4.12 static CSS emitted only when boost > 0.001.
    let dark_theme =
        default_preset().resolve_with_overrides(ColorMode::Dark, EyeCareMode::Comfort, false, None, None);
    assert!(generate_adaptive_scrim_css(&dark_theme, 0.0).is_empty());
    assert!(generate_adaptive_scrim_css(&dark_theme, f32::NAN).is_empty());
    let css = generate_adaptive_scrim_css(&dark_theme, MAX_ADAPTIVE_SCRIM_BOOST);
    assert!(css.contains(".nd-rail-island"));
    assert!(css.contains(".nd-quick-deck"));
    assert!(css.contains(".nd-osd-pill"));
    assert!(!css.contains("var(--"), "adaptive scrim CSS must be GTK 4.12 flattened");
    assert!(!css.contains("color-mix("), "adaptive scrim CSS must not emit color-mix()");
    assert!(!css.contains("NaN"));
}

#[test]
fn wallpaper_color_field_ready_updates_scrim_without_mutating_user_opacity_override() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.ColorDamperTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_visible = false;
        model.snapshot.wallpaper_path = Some("/walls/bright-snow.png".to_string());

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);

        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);
        coord.borrow_mut().expected_wallpaper_color_path = Some("/walls/bright-snow.png".to_string());
        coord.borrow_mut().wallpaper_color_gen = 1;

        handle_ui_event(
            &coord,
            UiEvent::WallpaperColorFieldReady {
                generation: Some(1),
                path: "/walls/bright-snow.png".to_string(),
                seeds_hex: vec!["#39c5bb".to_string(), "#1f6f8b".to_string()],
                edge_luma_p95_permille: Some([950, 900, 880, 910]),
                mean_luma_permille: Some(820),
                scene_cut: true,
            },
        );
        {
            let guard = coord.borrow();
            assert_eq!(guard.last_edge_luma_p95, Some([0.95, 0.90, 0.88, 0.91]));
            assert!(guard.last_applied_scrim_key.is_some());
            assert!(
                guard.model.theme.opacity_override.is_none(),
                "adaptive scrim must NEVER corrupt user opacity_override"
            );
            assert!(
                guard.model.gtk_warnings.is_empty(),
                "adaptive scrim CSS warnings: {:?}",
                guard.model.gtk_warnings
            );
        }

        let prev_key = coord.borrow().last_applied_scrim_key;
        handle_ui_event(
            &coord,
            UiEvent::WallpaperColorFieldReady {
                generation: Some(1),
                path: "/walls/bright-snow.png".to_string(),
                seeds_hex: vec!["#39c5bb".to_string(), "#1f6f8b".to_string()],
                edge_luma_p95_permille: Some([950, 900, 880, 910]),
                mean_luma_permille: Some(820),
                scene_cut: false,
            },
        );
        assert_eq!(coord.borrow().last_applied_scrim_key, prev_key);
    });
}

#[test]
fn desktop_mode_reports_subrequest_errors_retains_snapshot_on_partial_undo_and_preserves_night_light_fields()
{
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DesktopModeFixTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let user_state = UserDesktopState {
            night_light: niridesk_sys::apps_and_store::MigratedNightLightState {
                enabled: false,
                kelvin: 3650,
                schedule: true,
                start_hour: 20,
                end_hour: 6,
            },
            ..UserDesktopState::default()
        };
        let mut model = ShellModel::new(true, store, user_state);
        model.snapshot.rail_visible = false;
        model.snapshot.dnd_enabled = false;
        model.night_light_enabled = false;
        model.night_light_kelvin = 3650;

        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);

        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        let temp_dir = std::env::temp_dir().join(format!(
            "niridesk-desktop-mode-fix-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let snap_path = temp_dir.join("desktop-mode-snapshot.json");

        // 1. Applying `focus` preserves custom `user_state.night_light` schedule/hours
        //    and persists the snapshot to `snap_path`.
        let apply_resp = super::ipc_dispatch::handle_desktop_mode_with_dispatch(
            &coord,
            "focus",
            &snap_path,
            true,
            handle_ipc_request,
        );
        assert!(
            matches!(apply_resp, DaemonResponse::Ack { ref message } if message.starts_with("mode=focus applied=")),
            "expected Ack for focus apply, got {apply_resp:?}"
        );
        assert!(snap_path.exists(), "expected undo snapshot saved after focus");
        {
            let g = coord.borrow();
            assert!(g.model.user_state.night_light.schedule);
            assert_eq!(g.model.user_state.night_light.start_hour, 20);
            assert_eq!(g.model.user_state.night_light.end_hour, 6);
        }

        // 2. Partial failure during `focus` returns DaemonResponse::Error with accurate counts.
        let mut call_idx = 0usize;
        let partial_apply = super::ipc_dispatch::handle_desktop_mode_with_dispatch(
            &coord,
            "gaming",
            &snap_path,
            true,
            |rc, req| {
                call_idx += 1;
                if call_idx == 1 {
                    DaemonResponse::Error {
                        code: ErrorCode::SubsystemUnavailable,
                        message: "synthetic apply error".to_string(),
                    }
                } else {
                    handle_ipc_request(rc, req)
                }
            },
        );
        match partial_apply {
            DaemonResponse::Error { code, message } => {
                assert_eq!(code, ErrorCode::InternalError);
                assert!(message.contains("partial_failure"), "got: {message}");
                assert!(message.contains("failed=1"), "got: {message}");
                assert!(message.contains("synthetic apply error"), "got: {message}");
            }
            other => panic!("expected Error on partial gaming apply, got {other:?}"),
        }

        // 3. Partial failure during `undo` returns Error AND RETAINS the undo snapshot file!
        let mut undo_call_idx = 0usize;
        let partial_undo = super::ipc_dispatch::handle_desktop_mode_with_dispatch(
            &coord,
            "undo",
            &snap_path,
            true,
            |rc, req| {
                undo_call_idx += 1;
                if undo_call_idx == 1 {
                    DaemonResponse::Error {
                        code: ErrorCode::SubsystemUnavailable,
                        message: "synthetic undo error".to_string(),
                    }
                } else {
                    handle_ipc_request(rc, req)
                }
            },
        );
        assert!(undo_call_idx >= 1, "expected undo to dispatch at least one sub-request");
        match partial_undo {
            DaemonResponse::Error { code, message } => {
                assert_eq!(code, ErrorCode::InternalError);
                assert!(message.contains("mode=undo partial_failure"), "got: {message}");
                assert!(message.contains("failed=1"), "got: {message}");
            }
            other => panic!("expected Error on partial undo, got {other:?}"),
        }
        assert!(
            snap_path.exists(),
            "undo snapshot MUST be retained when any restore sub-request fails"
        );

        // 4. Clean `undo` succeeds, preserves night-light schedule/hours, and removes snapshot.
        let clean_undo = super::ipc_dispatch::handle_desktop_mode_with_dispatch(
            &coord,
            "undo",
            &snap_path,
            true,
            handle_ipc_request,
        );
        assert!(
            matches!(clean_undo, DaemonResponse::Ack { ref message } if message.starts_with("mode=undo applied=")),
            "expected Ack on clean undo, got {clean_undo:?}"
        );
        assert!(
            !snap_path.exists(),
            "undo snapshot MUST be removed after all restore sub-requests succeed"
        );
        {
            let g = coord.borrow();
            assert!(g.model.user_state.night_light.schedule);
            assert_eq!(g.model.user_state.night_light.start_hour, 20);
            assert_eq!(g.model.user_state.night_light.end_hour, 6);
            assert_eq!(g.model.night_light_kelvin, 3650);
        }

        // 5. Invalid mode still returns Error(InvalidArgument).
        let bad_resp = super::ipc_dispatch::handle_desktop_mode_with_dispatch(
            &coord,
            "not-a-mode",
            &snap_path,
            true,
            handle_ipc_request,
        );
        assert!(matches!(
            bad_resp,
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            }
        ));

        let _ = std::fs::remove_dir_all(&temp_dir);
    });
}

#[test]
fn hidden_drawers_defer_sync_rail_reports_strip_rebuild_and_desktop_mode_suppresses_sub_osd() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.Stage5FixUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        // 1. Rail `apply_geometry_and_edge` returns `true` when edge/style changes (strips rebuilt)
        //    and `false` on repeated unchanged calls; `sync_non_strip_from_model` updates cleanly.
        {
            let mut g = coord.borrow_mut();
            g.model.snapshot.rail_edge = DockEdge::Right;
            let s = &mut *g;
            assert!(s.rail.apply_geometry_and_edge(&s.model, false));
            assert!(!s.rail.apply_geometry_and_edge(&s.model, false));
            s.rail.sync_non_strip_from_model(&s.model);
            s.model.snapshot.rail_edge = DockEdge::Left;
            assert!(s.rail.apply_geometry_and_edge(&s.model, false));
        }

        // 2. Hidden `QuickDeck` & `NotificationDrawer` mark dirty flags instead of eager rebuild.
        coord.borrow_mut().quick_deck_dirty = false;
        handle_ui_event(&coord, UiEvent::SetPerfMode(PerfMode::Performance));
        assert!(coord.borrow().quick_deck_dirty);

        coord.borrow_mut().quick_deck_dirty = false;
        coord.borrow_mut().notif_drawer_dirty = false;
        handle_ui_event(&coord, UiEvent::ToggleDnd);
        assert!(coord.borrow().quick_deck_dirty);
        assert!(coord.borrow().notif_drawer_dirty);

        coord.borrow_mut().quick_deck_dirty = false;
        handle_ui_event(&coord, UiEvent::ToggleIdleInhibit);
        assert!(coord.borrow().quick_deck_dirty);

        coord.borrow_mut().notif_drawer_dirty = false;
        let _ = handle_ipc_request(
            &coord,
            DaemonRequest::SetClockTimezone {
                sync_with_system: true,
                timezone: None,
            },
        );
        assert!(coord.borrow().notif_drawer_dirty);

        // 3. `DesktopMode` suppresses intermediate OSDs inside sub-request dispatch and restores
        //    the flag afterward even before returning.
        assert!(!super::ipc_dispatch::is_sub_osd_suppressed());
        let mut saw_suppressed = false;
        let mut sub_calls = 0usize;
        let snap_path = std::env::temp_dir().join(format!(
            "niridesk-dm-suppress-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&snap_path);
        let resp = super::ipc_dispatch::handle_desktop_mode_with_dispatch(
            &coord,
            "focus",
            &snap_path,
            false,
            |rc, req| {
                sub_calls += 1;
                if super::ipc_dispatch::is_sub_osd_suppressed() {
                    saw_suppressed = true;
                }
                handle_ipc_request(rc, req)
            },
        );
        assert!(matches!(resp, DaemonResponse::Ack { .. }));
        assert!(sub_calls >= 1);
        assert!(saw_suppressed, "expected DesktopMode sub-requests to suppress intermediate OSD");
        assert!(!super::ipc_dispatch::is_sub_osd_suppressed());

        // Cleanup OSD window timer from unit test so headless test exits cleanly.
        coord.borrow().osd.hide_immediately();
        let _ = std::fs::remove_file(&snap_path);
    });
}

#[test]
fn dynamic_island_daemon_lifecycle_click_promote_sibling_exclusion_and_stage_projection() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.DynamicIslandDaemonTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            ),
        };
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
        let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);
        let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
        coord.borrow().wallpaper.window.set_visible(false);

        // 1. Finished (`Stopped`) track stays present in Stage rail projection with 100% progress.
        handle_ui_event(
            &coord,
            UiEvent::MprisUpdated(Some(MprisTrackInfo {
                bus_name: "org.mpris.MediaPlayer2.mpv".to_string(),
                player_identity: "mpv".to_string(),
                title: "Encore".to_string(),
                artist: "Artist".to_string(),
                album: String::new(),
                art_url: None,
                status: MprisPlaybackStatus::Stopped,
                position_us: 180_000_000,
                length_us: Some(180_000_000),
            })),
        );
        {
            let g = coord.borrow();
            let stage_state = super::stage_rail_bridge::build_stage_rail_state(&g.model);
            assert!(stage_state.media_present);
            assert!(!stage_state.media_playing);
            assert_eq!(stage_state.media_label.as_deref(), Some("Encore"));
            assert_eq!(stage_state.media_progress_permille, Some(1000));
            assert!(!stage_state.media_island_open);
        }

        // 2. Clicking the rail pill expands Dynamic Island in PinnedClick mode & flips stage highlight.
        handle_ui_event(&coord, UiEvent::DynamicIslandRailClick);
        {
            let g = coord.borrow();
            assert!(g.is_dynamic_island_open());
            assert_eq!(
                g.island_open_trigger,
                Some(crate::surfaces::dynamic_island::IslandOpenTrigger::PinnedClick)
            );
            let stage_state = super::stage_rail_bridge::build_stage_rail_state(&g.model);
            assert!(stage_state.media_island_open);
        }

        // 3. Opening QuickDeck mutually excludes Dynamic Island cleanly.
        let _ = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::QuickDeck,
            SurfaceAction::Open,
            false,
        );
        assert!(coord.borrow().is_quick_deck_open());
        assert!(!coord.borrow().is_dynamic_island_open());

        // 4. Fresh Hover open + immediate rail click promotes Hover -> PinnedClick (does NOT slam shut).
        {
            let mut g = coord.borrow_mut();
            g.island_open_trigger =
                Some(crate::surfaces::dynamic_island::IslandOpenTrigger::Hover);
        }
        let _ = ShellCoordinator::set_surface_visibility(
            &coord,
            &ShellSurface::DynamicIsland,
            SurfaceAction::Open,
            false,
        );
        assert!(coord.borrow().is_dynamic_island_open());
        assert!(!coord.borrow().is_quick_deck_open());
        assert_eq!(
            coord.borrow().island_open_trigger,
            Some(crate::surfaces::dynamic_island::IslandOpenTrigger::Hover)
        );
        handle_ui_event(&coord, UiEvent::DynamicIslandRailClick);
        assert!(coord.borrow().is_dynamic_island_open());
        assert_eq!(
            coord.borrow().island_open_trigger,
            Some(crate::surfaces::dynamic_island::IslandOpenTrigger::PinnedClick)
        );

        // 5. Clicking rail pill again collapses cleanly.
        handle_ui_event(&coord, UiEvent::DynamicIslandRailClick);
        assert!(!coord.borrow().is_dynamic_island_open());
        assert_eq!(coord.borrow().island_open_trigger, None);
    });
}
