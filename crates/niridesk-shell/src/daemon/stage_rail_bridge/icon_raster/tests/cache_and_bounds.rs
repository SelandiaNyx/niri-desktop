//! SNI tray icon path validation and pixmap clamping, UI icon spec branch/hash sensitivity, and
//! app/UI slot resolver security tests for `stage_rail_bridge::icon_raster::{resolvers,ui_specs}`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use niridesk_design::ColorMode;
use niridesk_ipc::stage::MAX_STAGE_ICON_PIXELS;
use niridesk_ipc::{DockEdge, PerfMode};
use niridesk_sys::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, DesktopAppEntry, MprisPlaybackStatus,
    MprisTrackInfo, NetworkStatus, SniIconPixmap, SniItemCategory, SniItemSnapshot, SniItemStatus,
    StateStore, UserDesktopState, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};

use crate::state::ShellModel;
use crate::surfaces::rail::bundled_icons::TelemGlyph;

use super::super::resolvers::{
    resolve_app_icon_rgba8, resolve_sni_tray_icon_rgba8, resolve_ui_slot_icon_rgba8,
};
use super::super::ui_specs::{UiIconKind, UiIconSpec, build_ui_icon_specs, compute_ui_slot_hash};
use super::minimal_solid_svg;
use niridesk_sys::fs_safe::transaction::PrivateStage;

fn base_sni_item(icon_name: &str) -> SniItemSnapshot {
    SniItemSnapshot {
        registered_id: "org.example.Test".into(),
        bus_name: ":1.99".into(),
        object_path: "/StatusNotifierItem".into(),
        interface_name: "org.kde.StatusNotifierItem".into(),
        id: "test-item".into(),
        title: "Test".into(),
        status: SniItemStatus::Active,
        category: SniItemCategory::ApplicationStatus,
        icon_name: icon_name.into(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: None,
        item_is_menu: false,
        menu_path: None,
        owner_pid: None,
        process_name: None,
    }
}

fn solid_pixmap(width: u32, height: u32, rgba: [u8; 4]) -> SniIconPixmap {
    let n = (width as usize) * (height as usize);
    let af = u16::from(rgba[3]);
    let pr = ((u16::from(rgba[0]) * af + 127) / 255) as u8;
    let pg = ((u16::from(rgba[1]) * af + 127) / 255) as u8;
    let pb = ((u16::from(rgba[2]) * af + 127) / 255) as u8;
    SniIconPixmap {
        width,
        height,
        rgba8: rgba.repeat(n),
        cairo_bgra8_premultiplied: [pb, pg, pr, rgba[3]].repeat(n),
    }
}

fn desktop_entry(id: &str, path: PathBuf, icon: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.into(),
        desktop_path: path,
        name_en: id.into(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some(icon.into()),
        exec_raw: "app".into(),
        exec_argv: vec!["app".into()],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn ephemeral_model() -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory store");
    ShellModel::new(true, store, UserDesktopState::default())
}

#[test]
fn resolve_sni_tray_icon_validates_paths_clamps_pixmap_and_handles_fcitx() {
    let root = PrivateStage::in_runtime("sni-resolve").unwrap();

    for bad in ["../nonexistent-niridesk-icon.png", "relative/path/no-icon.png", ""] {
        assert!(resolve_sni_tray_icon_rgba8(&base_sni_item(bad), 26).is_none());
    }

    // Zero-dimension, short-buffer, and near-transparent (alpha <= 8) pixmaps are rejected.
    let mut bad_pix = base_sni_item("");
    bad_pix.icon_pixmap = Some(SniIconPixmap {
        width: 0,
        height: 4,
        rgba8: vec![],
        cairo_bgra8_premultiplied: vec![],
    });
    assert!(resolve_sni_tray_icon_rgba8(&bad_pix, 24).is_none());
    bad_pix.icon_pixmap = Some(solid_pixmap(2, 2, [255, 0, 0, 8]));
    assert!(resolve_sni_tray_icon_rgba8(&bad_pix, 24).is_none());
    bad_pix.icon_pixmap = Some(SniIconPixmap {
        width: 2,
        height: 2,
        rgba8: vec![255; 15],
        cairo_bgra8_premultiplied: vec![255; 15],
    });
    assert!(resolve_sni_tray_icon_rgba8(&bad_pix, 24).is_none());

    // Visibility threshold alpha == 9 succeeds and clamps target_px to `16..=64` so square SNI
    // pixmaps always stay strictly within `MAX_STAGE_ICON_PIXELS` (`8_192`).
    let mut ok_pix = base_sni_item("bad\u{202E}\nicon");
    ok_pix.id = "org.fcitx.Fcitx5".into();
    ok_pix.title = "输入法".into();
    ok_pix.icon_pixmap = Some(solid_pixmap(2, 2, [64, 180, 220, 9]));
    for (req, expected_dim) in [
        (0_u16, 16_u16),
        (16, 16),
        (32, 32),
        (64, 64),
        (90, 64),
        (91, 64),
        (128, 64),
        (200, 64),
    ] {
        let (w, h, px) = resolve_sni_tray_icon_rgba8(&ok_pix, req).expect("visible pixmap");
        assert_eq!((w, h), (expected_dim, expected_dim), "req={req}");
        assert_eq!(px.len(), usize::from(w) * usize::from(h) * 4);
        assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
    }

    // Direct absolute SVG file path and NeedsAttention + icon_theme_path resolution.
    let theme_dir = root.path().join("icons");
    fs::create_dir_all(&theme_dir).expect("create sni theme dir");
    fs::write(theme_dir.join("attn-bell.svg"), minimal_solid_svg("#FF6666")).expect("attn svg");
    let mut attn = base_sni_item("normal-missing");
    attn.status = SniItemStatus::NeedsAttention;
    attn.attention_icon_name = Some("attn-bell".into());
    attn.icon_theme_path = Some(theme_dir.to_string_lossy().into_owned());
    if let Some((w, h, px)) = resolve_sni_tray_icon_rgba8(&attn, 24) {
        assert_eq!((w, h, px.len()), (24, 24, 24 * 24 * 4));
    }

    let direct_svg = root.path().join("direct-tray.svg");
    fs::write(&direct_svg, minimal_solid_svg("#39C5BB")).expect("write direct svg");
    if let Some((w, h, px)) = resolve_sni_tray_icon_rgba8(&base_sni_item(&direct_svg.to_string_lossy()), 20) {
        assert_eq!((w, h, px.len()), (20, 20, 20 * 20 * 4));
    }
}

#[test]
fn ui_specs_cover_all_branches_and_slot_hashes_are_nonzero_and_sensitive() {
    let mut model = ephemeral_model();
    let base_specs = build_ui_icon_specs(&model);
    let base_slots: HashSet<&'static str> = base_specs.iter().map(|s| s.slot).collect();
    for req in ["brand", "vol", "net", "bt", "perf", "notif", "ai", "deck"] {
        assert!(base_slots.contains(req), "missing baseline slot {req}");
    }
    assert_eq!(base_slots.len(), base_specs.len());
    let mut seen_hashes = HashSet::new();
    for spec in &base_specs {
        let h = compute_ui_slot_hash(spec);
        assert_ne!(h, 0);
        assert_eq!(h, compute_ui_slot_hash(spec));
        assert!(seen_hashes.insert(h), "collision on {}", spec.slot);
    }

    // Volume threshold transitions.
    let find_slot = |m: &ShellModel, slot: &str| {
        build_ui_icon_specs(m).into_iter().find(|s| s.slot == slot).expect("slot")
    };
    for (muted, pct, expected) in [
        (true, 80_u16, "audio-volume-muted-symbolic"),
        (false, 0, "audio-volume-muted-symbolic"),
        (false, 1, "audio-volume-low-symbolic"),
        (false, 33, "audio-volume-low-symbolic"),
        (false, 34, "audio-volume-medium-symbolic"),
        (false, 66, "audio-volume-medium-symbolic"),
        (false, 67, "audio-volume-high-symbolic"),
        (false, 100, "audio-volume-high-symbolic"),
    ] {
        model.snapshot.audio_muted = muted;
        model.snapshot.audio_volume_percent = pct;
        assert_eq!(find_slot(&model, "vol").icon_name, expected);
    }

    // Network offline / wifi branches.
    model.network_status = Some(NetworkStatus {
        nm_state: 20,
        connected: false,
        connectivity: 1,
        primary_connection_type: String::new(),
        wifi_enabled: false,
        wifi_hardware_enabled: true,
        active_ssid: None,
        vpn_active: false,
        active_vpn_names: vec![],
    });
    assert_eq!(find_slot(&model, "net").icon_name, "network-offline-symbolic");
    assert_eq!(find_slot(&model, "net").tint, Some(model.theme.roles.ink_muted));
    let nm = model.network_status.as_mut().expect("nm");
    nm.connected = true;
    nm.primary_connection_type = "802-11-wireless".into();
    assert!(find_slot(&model, "net").icon_name.contains("wireless"));

    // Bluetooth powered off -> powered on -> connected.
    model.bluetooth.adapters.push(BluetoothAdapterInfo {
        object_path: "/org/bluez/hci0".into(),
        address: "00:11:22:33:44:55".into(),
        alias: "Adapter".into(),
        powered: false,
        discovering: false,
    });
    assert_eq!(find_slot(&model, "bt").tint, Some(model.theme.roles.ink_muted));
    model.bluetooth.adapters.first_mut().expect("bt").powered = true;
    assert_eq!(find_slot(&model, "bt").tint, Some(model.theme.roles.ink));
    model.bluetooth.devices.push(BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_1".into(),
        address: "AA:BB:CC:DD:EE:FF".into(),
        name: "Headphones".into(),
        icon: "audio-headset".into(),
        paired: true,
        trusted: true,
        connected: true,
        battery_percent: Some(75),
    });
    assert_eq!(find_slot(&model, "bt").tint, Some(model.theme.roles.accent));

    // Perf mode, DND, open surfaces, orientation/polarity flip, and optional slots.
    for perf in PerfMode::ALL {
        model.snapshot.perf_mode = perf;
        let expected = match perf {
            PerfMode::Performance | PerfMode::Gaming => model.theme.roles.accent,
            PerfMode::Eco | PerfMode::Balanced => model.theme.roles.ink,
        };
        assert_eq!(find_slot(&model, "perf").tint, Some(expected));
    }
    model.snapshot.dnd_enabled = true;
    model.snapshot.open_surfaces = vec!["niridesk-ai".into(), "niridesk-deck".into()];
    model.snapshot.rail_edge = DockEdge::Left;
    model.theme.mode = ColorMode::Light;
    assert_ne!(
        compute_ui_slot_hash(&find_slot(&model, "brand")),
        compute_ui_slot_hash(base_specs.iter().find(|s| s.slot == "brand").expect("brand"))
    );
    assert_eq!(find_slot(&model, "ai").tint, Some(model.theme.roles.accent));
    assert_eq!(find_slot(&model, "deck").tint, Some(model.theme.roles.accent));

    model.wireless_batteries.devices.push(WirelessBatteryDevice {
        id: "mouse-1".into(),
        name: "Mouse".into(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::UPower,
        percent: Some(15),
        charging_state: WirelessChargingState::Discharging,
        level: None,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    });
    model.mpris = Some(MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.test".into(),
        player_identity: "Test".into(),
        title: "Track".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: None,
    });
    model.snapshot.mic_muted = true;
    model.snapshot.idle_inhibited = true;
    model.snapshot.rail_show_telemetry = true;
    let full_slots: HashSet<&'static str> = build_ui_icon_specs(&model).into_iter().map(|s| s.slot).collect();
    for opt in ["batt", "media", "mic_muted", "awake", "telem_cpu", "telem_gpu", "telem_mem"] {
        assert!(full_slots.contains(opt), "missing optional slot {opt}");
    }
    assert_eq!(find_slot(&model, "batt").tint, Some(model.theme.roles.warning));

    // Distinct hashes across every UiIconKind variant.
    let mut kind_hashes = HashSet::new();
    for kind in [
        UiIconKind::ThemeSymbolic,
        UiIconKind::BrandVector { vertical: false, dark: true },
        UiIconKind::BrandVector { vertical: true, dark: false },
        UiIconKind::BundledAiRobot,
        UiIconKind::BundledDeckSliders,
        UiIconKind::BundledTelemetry(TelemGlyph::Cpu),
        UiIconKind::BundledTelemetry(TelemGlyph::Gpu),
        UiIconKind::BundledTelemetry(TelemGlyph::Mem),
    ] {
        let s = UiIconSpec { slot: "s", icon_name: "ic", tint: None, kind };
        assert!(kind_hashes.insert(compute_ui_slot_hash(&s)));
    }
}

#[test]
fn resolve_ui_slot_and_app_icons_handle_unknown_and_traversal_entries() {
    let root = PrivateStage::in_runtime("resolve-ui-app").unwrap();
    let mut model = ephemeral_model();

    assert!(resolve_ui_slot_icon_rgba8(&model, "no-such-slot", 24).is_none());
    for slot in ["brand", "ai", "deck"] {
        if let Some((w, h, px)) = resolve_ui_slot_icon_rgba8(&model, slot, 24) {
            assert_eq!(px.len(), usize::from(w) * usize::from(h) * 4);
            assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
        }
    }

    let bad_icon = root.path().join("notes.txt");
    fs::write(&bad_icon, b"not an image").expect("write txt");
    let good_svg = root.path().join("app.svg");
    fs::write(&good_svg, minimal_solid_svg("#39C5BB")).expect("write app svg");
    model.desktop_apps = vec![
        desktop_entry("org.example.Bad.desktop", root.path().join("bad.desktop"), "../traversal.png"),
        desktop_entry("org.example.Txt.desktop", root.path().join("txt.desktop"), &bad_icon.to_string_lossy()),
        desktop_entry("org.example.Good.desktop", root.path().join("good.desktop"), &good_svg.to_string_lossy()),
    ];

    assert!(resolve_app_icon_rgba8(&model, "", 24).is_none());
    assert!(resolve_app_icon_rgba8(&model, "org.example.Bad", 24).is_none());
    assert!(resolve_app_icon_rgba8(&model, "org.example.Txt", 24).is_none());
    if let Some((w, h, px)) = resolve_app_icon_rgba8(&model, "org.example.Good", 24) {
        assert_eq!((w, h, px.len()), (24, 24, 24 * 24 * 4));
    }
}
