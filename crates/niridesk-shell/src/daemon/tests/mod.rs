//! Integrated GTK4 + `ShellCoordinator` verification suite covering strict single-language
//! copy purity (`zh_CN` and `en_US`) across all 10 spatial surfaces, 4-way `DockEdge` reflow,
//! Niri-aware Studio `Mod+I` toggle lifecycle, `NotificationRuleEngine`, sibling mutual exclusion,
//! Polkit priority, mixed-media wallpaper transitions, and wireless battery HUD synchronization.
//!
//! - `copy_audit`: offscreen GTK4 widget tree single-language copy audit.
//! - `default_backdrop`: Stage default handoff, exit and independent media ownership.
//! - `reflow`: 4-way `DockEdge` reflow, `RailStyle`, `Mod+I` Studio toggle & overlay exclusion.
//! - `rules`: `NotificationRuleEngine`, Toast expiry, mixed-media wallpaper & `OpenStudioCard` IPC.
//! - `wallpaper_and_scrim`: wallpaper color extraction race/damper/persistence/adaptive scrim.
//! - `modes_and_island`: desktop mode, deferred drawer sync & Dynamic Island lifecycle.
//! - `startup_and_reminders`: startup timer teardown safety and calendar reminder sanitization.

mod copy_audit;
mod default_backdrop;
mod modes_and_island;
mod reflow;
mod rules;
mod startup_and_reminders;
mod wallpaper_and_scrim;

pub(super) use std::collections::HashMap;
pub(super) use std::path::PathBuf;

pub(super) use gio::prelude::*;
pub(super) use gtk4::prelude::*;
pub(super) use niridesk_design::{tr, validate_single_language_copy};
pub(super) use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode, OsdPayload, PerfMode,
    RailStyle, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
pub(super) use niridesk_sys::{
    AiSessionManager, BluetoothAdapterInfo, BluetoothDeviceInfo,
    BrightnessController, CpuTelemetry, DesktopAppEntry, GpuDeviceInfo, GpuEngineUtilization,
    GpuTelemetry, MemoryTelemetry, MprisPlaybackStatus, MprisTrackInfo, NetworkStatus,
    NewNotification, NiriWindow, NiriWindowLayout, NiriWorkspace, NotificationRule,
    NotificationRuleAction, NotificationRuleEngine, SinkInfo, SniIconPixmap, SniItemCategory,
    SniItemSnapshot, SniItemStatus, SniToolTip, StateStore, SystemTelemetrySnapshot,
    UserDesktopState, WifiAccessPoint, WifiSecurity, WirelessBatteryDevice,
    WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};
pub(super) use tokio::sync::{broadcast, mpsc};

pub(super) use super::domain_pipelines;
pub(super) use super::ipc_dispatch;
pub(super) use super::ipc_dispatch::handle_ipc_request;
pub(super) use super::stage_rail_bridge;
pub(super) use super::theme_engine;
pub(super) use super::ui_events::handle_ui_event;
pub(super) use super::{STUDIO_APP_ID, ShellCoordinator, ThemeUpdateParams};
pub(super) use crate::backend::BackendHandle;
pub(super) use crate::notifications_dbus::{IncomingDbusNotification, OutboundNotificationSignal};
pub(super) use crate::state::{
    BackendCommand, OmniMode, PowerActionKind, QuickDeckSection, ShellModel, UiEvent,
};
pub(super) use crate::surfaces::ai_drawer::AiDrawerSurface;
pub(super) use crate::surfaces::collect_widget_copy_strings;
pub(super) use crate::surfaces::notifications::NotificationDrawerSurface;
pub(super) use crate::surfaces::omniray::OmniRaySurface;
pub(super) use crate::surfaces::osd::MicroOsdSurface;
pub(super) use crate::surfaces::passkey::PasskeyPromptSurface;
pub(super) use crate::surfaces::polkit::PolkitDialogSurface;
pub(super) use crate::surfaces::power::PowerOverlaySurface;
pub(super) use crate::surfaces::quick_deck::QuickDeckSurface;
pub(super) use crate::surfaces::rail::SpatialRailSurface;
pub(super) use crate::surfaces::toast::{ToastItem, ToastOverlaySurface};
pub(super) use crate::surfaces::wallpaper::WallpaperSurface;

pub(super) fn assert_surface_single_language(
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

pub(super) fn populate_model_fixtures_for_locale(model: &mut ShellModel, locale: UiLocale) {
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

    let fixture = niridesk_sys::StateStore::open_in_memory().unwrap();
    fixture
        .record_clipboard("text/plain;charset=utf-8", b"#39C5BB", 1_700_000_000_000)
        .unwrap();
    model.store.clipboard = std::rc::Rc::new(fixture.recent_clipboard_summaries(1).unwrap());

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
    model.bluetooth.adapters.push(BluetoothAdapterInfo {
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
                level: None,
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
                level: None,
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
                level: None,
                needs_udev_permission: true,
                dev_path: Some("/dev/hidraw4".to_string()),
                vid_pid: Some("1532:0200".to_string()),
                mac_address: None,
            },
        ],
        unreported_peripherals: Vec::new(),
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
            runtime_suspended: Some(false),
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
