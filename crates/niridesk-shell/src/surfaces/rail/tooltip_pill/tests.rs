//! Unit tests for `tooltip_pill`: 4-edge margin clamping, single-language tooltips,
//! running app & SNI tray friendly identity resolution, GTK4 fallback formatting, and
//! 2-line semantic tooltip surface measurement.

use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{DesktopAppEntry, NiriWindow, SniItemSnapshot, StateStore, UserDesktopState};

use super::identity::{RailTooltipCopy, resolve_running_app_identity, resolve_tray_item_identity};
use super::stage_resolve::{resolve_stage_rail_tooltip, resolve_stage_rail_tooltip_rich};
use super::surface::{
    RailTooltipSurface, TOOLTIP_EDGE_CLAMP_PX, TOOLTIP_RAIL_GAP_PX, TOOLTIP_SHOW_DELAY_MS,
    apply_tooltip_presentation, compute_tooltip_margins, format_gtk4_fallback_tooltip,
};
use crate::state::ShellModel;

use gtk4::prelude::*;

#[test]
fn tooltip_margins_clamp_cleanly_across_all_4_edges() {
    // Top bar left edge clamp (cross_margin = 6px because exclusive_zone = 0 already clears rail)
    let (top_m, left_m) =
        compute_tooltip_margins(DockEdge::Top, 12, 22, 1920, 1080, 200, 48);
    assert_eq!(top_m, TOOLTIP_RAIL_GAP_PX);
    assert_eq!(left_m, TOOLTIP_EDGE_CLAMP_PX);

    // Top bar centered under icon
    let (top_center, center_left) =
        compute_tooltip_margins(DockEdge::Top, 300, 22, 1920, 1080, 200, 48);
    assert_eq!(top_center, TOOLTIP_RAIL_GAP_PX);
    assert_eq!(center_left, 200);

    // Top bar right edge clamp
    let (_, right_clamped) =
        compute_tooltip_margins(DockEdge::Top, 1910, 22, 1920, 1080, 200, 48);
    assert_eq!(right_clamped, 1920 - 200 - TOOLTIP_EDGE_CLAMP_PX);

    // Left vertical rail bottom clamp
    let (left_cross, bot_clamped) =
        compute_tooltip_margins(DockEdge::Left, 24, 1075, 1920, 1080, 200, 48);
    assert_eq!(left_cross, TOOLTIP_RAIL_GAP_PX);
    assert_eq!(bot_clamped, 1080 - 48 - TOOLTIP_EDGE_CLAMP_PX);
}

#[test]
fn resolve_stage_rail_tooltip_covers_core_targets_in_both_locales() {
    let store = StateStore::open_in_memory().unwrap();
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.snapshot.locale = UiLocale::ZhCn;
    assert!(
        resolve_stage_rail_tooltip(&model, "ai")
            .unwrap()
            .contains("AI")
    );
    assert!(
        resolve_stage_rail_tooltip(&model, "clock")
            .unwrap()
            .contains("农历")
    );
    assert!(
        resolve_stage_rail_tooltip(&model, "deck")
            .unwrap()
            .contains("快捷控制舱")
    );
    assert!(
        resolve_stage_rail_tooltip(&model, "ws:2")
            .unwrap()
            .contains("02")
    );

    model.snapshot.locale = UiLocale::EnUs;
    assert_eq!(
        resolve_stage_rail_tooltip(&model, "ai").as_deref(),
        Some("AI Assistant (Mod+A)")
    );
    assert!(
        resolve_stage_rail_tooltip(&model, "clock")
            .unwrap()
            .contains("Calendar")
    );
}

fn make_desktop_app(
    desktop_id: &str,
    name_en: &str,
    name_zh: Option<&str>,
    wm_class: Option<&str>,
) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: desktop_id.to_string(),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{desktop_id}")),
        name_en: name_en.to_string(),
        name_zh: name_zh.map(ToOwned::to_owned),
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: desktop_id.to_string(),
        exec_argv: vec![],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: wm_class.map(ToOwned::to_owned),
        prefers_dgpu: false,
    }
}

fn make_tray(
    registered_id: &str,
    id: &str,
    title: &str,
    tooltip_title: &str,
    tooltip_desc: &str,
    owner_pid: Option<u32>,
    process_name: Option<&str>,
) -> SniItemSnapshot {
    use niridesk_sys::{SniItemCategory, SniItemStatus, SniToolTip};
    SniItemSnapshot {
        registered_id: registered_id.to_string(),
        bus_name: registered_id
            .split('/')
            .next()
            .unwrap_or(":1.99")
            .to_string(),
        object_path: "/StatusNotifierItem".to_string(),
        interface_name: "org.kde.StatusNotifierItem".to_string(),
        id: id.to_string(),
        title: title.to_string(),
        status: SniItemStatus::Active,
        category: SniItemCategory::ApplicationStatus,
        icon_name: String::new(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: if tooltip_title.is_empty() && tooltip_desc.is_empty() {
            None
        } else {
            Some(SniToolTip {
                icon_name: String::new(),
                title: tooltip_title.to_string(),
                description: tooltip_desc.to_string(),
            })
        },
        item_is_menu: false,
        menu_path: Some("/MenuBar".to_string()),
        owner_pid,
        process_name: process_name.map(ToOwned::to_owned),
    }
}

#[test]
fn running_app_identity_resolves_friendly_name_and_tech_id_for_antigravity() {
    use niridesk_sys::NiriWindowLayout;

    let apps = vec![make_desktop_app(
        "antigravity.desktop",
        "Antigravity",
        None,
        Some("antigravity-app"),
    )];
    let win = NiriWindow {
        id: 7,
        title: Some(
            "tooltip_pill.rs — NiriDesk workspace with a very long document title for ellipsis"
                .to_string(),
        ),
        app_id: Some("antigravity-app".to_string()),
        pid: Some(1234),
        workspace_id: Some(10),
        is_focused: true,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    };

    let zh = resolve_running_app_identity(&win, 2, Some(1), &apps, UiLocale::ZhCn);
    assert_eq!(zh.primary, "Antigravity");
    assert_eq!(zh.tech_id.as_deref(), Some("antigravity-app"));
    let zh_sec = zh.secondary.as_deref().unwrap();
    assert!(zh_sec.contains("tooltip_pill.rs"));
    assert!(zh_sec.contains("工作区 01"));
    assert!(zh_sec.contains("2 个窗口"));
    assert!(zh_sec.contains("左键聚焦 · 中键关闭"));

    let en = resolve_running_app_identity(&win, 1, Some(3), &apps, UiLocale::EnUs);
    assert_eq!(en.primary, "Antigravity");
    assert_eq!(en.tech_id.as_deref(), Some("antigravity-app"));
    let en_sec = en.secondary.as_deref().unwrap();
    assert!(en_sec.contains("WS 03"));
    assert!(en_sec.contains("Click focus · Mid close"));
    assert!(!en_sec.contains("windows"));
}

#[test]
fn tray_identity_resolves_fcitx5_wine_status_icon_suffix_and_empty_fallbacks() {
    let apps = vec![
        make_desktop_app("org.fcitx.Fcitx5.desktop", "Fcitx 5", Some("Fcitx 5"), None),
        make_desktop_app("net.lutris.Lutris.desktop", "Lutris", Some("Lutris 游戏库"), None),
    ];

    // 1. Fcitx5 with layout tooltip
    let fcitx = make_tray(
        ":1.50/StatusNotifierItem",
        "Fcitx",
        "输入法",
        "键盘 - 英语（美国）",
        "",
        Some(500),
        Some("fcitx5"),
    );
    let f_zh = resolve_tray_item_identity(&fcitx, &apps, UiLocale::ZhCn);
    assert_eq!(f_zh.primary, "Fcitx5 输入法");
    assert_eq!(f_zh.tech_id.as_deref(), Some("fcitx5"));
    let f_zh_sec = f_zh.secondary.as_deref().unwrap();
    assert!(f_zh_sec.contains("键盘 - 英语（美国）"));
    assert!(f_zh_sec.contains("左键打开 · 右键菜单"));

    let f_en = resolve_tray_item_identity(&fcitx, &apps, UiLocale::EnUs);
    assert_eq!(f_en.primary, "Fcitx5 Input Method");
    assert_eq!(f_en.tech_id.as_deref(), Some("fcitx5"));
    assert!(f_en.secondary.as_deref().unwrap().contains("Click open · Right-click menu"));

    // 2. Wine tray icon
    let wine = make_tray(
        ":1.61/StatusNotifierItem",
        "wine-0x100e6-3",
        "蓝色星原：旅谣",
        "",
        "",
        Some(610),
        Some("azurpromilia.exe"),
    );
    let w_zh = resolve_tray_item_identity(&wine, &apps, UiLocale::ZhCn);
    assert_eq!(w_zh.primary, "蓝色星原：旅谣");
    assert_eq!(w_zh.tech_id.as_deref(), Some("azurpromilia.exe"));
    assert!(w_zh.secondary.as_deref().unwrap().contains("左键打开 · 右键菜单"));

    // 3. `*_status_icon_<digits>` suffix stripped cleanly
    let steam = make_tray(
        ":1.70/StatusNotifierItem",
        "steam_status_icon_0",
        "",
        "Steam",
        "2 位好友在线",
        Some(700),
        Some("steam"),
    );
    let s_zh = resolve_tray_item_identity(&steam, &apps, UiLocale::ZhCn);
    assert_eq!(s_zh.primary, "Steam");
    assert_eq!(s_zh.tech_id, None); // identical case-insensitively to primary
    assert!(s_zh.secondary.as_deref().unwrap().contains("2 位好友在线"));

    // 4. Desktop app lookup via `process_name` / stripped ID
    let lutris = make_tray(
        ":1.71/StatusNotifierItem",
        "net.lutris.Lutris_status_icon_2",
        "",
        "",
        "",
        Some(710),
        None,
    );
    let l_zh = resolve_tray_item_identity(&lutris, &apps, UiLocale::ZhCn);
    assert_eq!(l_zh.primary, "Lutris 游戏库");
    assert_eq!(l_zh.tech_id.as_deref(), Some("net.lutris.Lutris"));

    // 5. Cryptic/empty tray item falls back to `process_name`
    let proc_only = make_tray(
        ":1.80/StatusNotifierItem",
        "",
        "",
        "",
        "",
        Some(800),
        Some("mystery-daemon"),
    );
    let p_zh = resolve_tray_item_identity(&proc_only, &apps, UiLocale::ZhCn);
    assert_eq!(p_zh.primary, "mystery-daemon");
    assert_eq!(p_zh.tech_id, None);

    // 6. Completely empty tray item falls back to `PID <n>`
    let pid_only = make_tray(":1.81/StatusNotifierItem", ":1.81", ":1.81", "", "", Some(812), None);
    let pid_en = resolve_tray_item_identity(&pid_only, &apps, UiLocale::EnUs);
    assert_eq!(pid_en.primary, "PID 812");

    // 7. Even without PID, falls back to bus_name (never empty)
    let bus_only = make_tray(":1.82/StatusNotifierItem", "", "", "", "", None, None);
    let bus_en = resolve_tray_item_identity(&bus_only, &apps, UiLocale::EnUs);
    assert_eq!(bus_en.primary, ":1.82");
}

#[test]
fn resolve_stage_rail_tooltip_rich_handles_tray_and_app_targets_end_to_end() {
    let store = StateStore::open_in_memory().unwrap();
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.snapshot.locale = UiLocale::ZhCn;
    model.tray_items = vec![make_tray(
        ":1.50/StatusNotifierItem", "Fcitx", "输入法", "键盘 - 英语（美国）",
        "", Some(500), Some("fcitx5"),
    )];

    model.prepare_test_tray();
    let target = format!("tray:{}", model.stage_tray_key(&model.tray_items[0]).unwrap());
    assert!(resolve_stage_rail_tooltip_rich(&model, "tray::1.50/StatusNotifierItem").is_none());
    let rich = resolve_stage_rail_tooltip_rich(&model, &target)
        .expect("rich tray tooltip");
    assert_eq!(rich.primary, "Fcitx5 输入法");
    assert_eq!(rich.tech_id.as_deref(), Some("fcitx5"));
    let flat = resolve_stage_rail_tooltip(&model, &target)
        .expect("flat tray tooltip");
    assert!(flat.contains("Fcitx5 输入法"));
    assert!(flat.contains("fcitx5"));
    assert!(flat.contains("键盘 - 英语（美国）"));

    // Built-in buttons expose crisp copy in both locales
    for key in [
        "launcher", "clock", "recording", "cast", "telem_cpu", "telem_gpu", "telem_mem",
        "telem_net", "vol", "net", "bt", "batt", "perf", "notif", "ai", "deck", "power",
        "ws:1",
    ] {
        let copy = resolve_stage_rail_tooltip_rich(&model, key)
            .unwrap_or_else(|| panic!("missing tooltip for {key}"));
        assert!(!copy.primary.is_empty(), "empty primary for {key}");
    }
}

#[test]
fn format_gtk4_fallback_tooltip_formats_two_line_and_single_line_cleanly() {
    let with_both = RailTooltipCopy::new(
        "Antigravity",
        Some("antigravity-app".into()),
        Some("WS 01 · Click focus · Mid close".into()),
    );
    assert_eq!(
        format_gtk4_fallback_tooltip(&with_both),
        "Antigravity (antigravity-app)\nWS 01 · Click focus · Mid close"
    );

    let primary_only = RailTooltipCopy::new("AI Assistant (Mod+A)", None, None);
    assert_eq!(
        format_gtk4_fallback_tooltip(&primary_only),
        "AI Assistant (Mod+A)"
    );

    let primary_and_sec =
        RailTooltipCopy::new("System Audio", None, Some("Click Mixer".into()));
    assert_eq!(
        format_gtk4_fallback_tooltip(&primary_and_sec),
        "System Audio\nClick Mixer"
    );
}

#[test]
fn tooltip_surface_builds_two_line_semantic_widgets_with_200ms_delay() {
    assert_eq!(TOOLTIP_SHOW_DELAY_MS, 200);
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.TooltipTwoLineUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();
        let surface = RailTooltipSurface::new(&app, ui_tx);

        assert!(!surface.window.can_target());
        assert!(!surface.window.is_resizable());
        assert!(surface.primary_label.has_css_class("nd-rail-tooltip-primary"));
        assert!(surface.tech_id_badge.has_css_class("nd-rail-tooltip-tech-id"));
        assert!(surface.secondary_label.has_css_class("nd-rail-tooltip-secondary"));
        assert!(!surface.tech_id_badge.property::<bool>("visible"));
        assert!(!surface.secondary_label.property::<bool>("visible"));

        let copy = RailTooltipCopy::new(
            "Fcitx5 输入法",
            Some("fcitx5".into()),
            Some("键盘 - 英语（美国） · 左键打开 · 右键菜单".into()),
        );
        apply_tooltip_presentation(
            &surface.window,
            &surface.pill,
            &surface.primary_label,
            &surface.tech_id_badge,
            &surface.secondary_label,
            &surface.last_edge,
            &copy,
            DockEdge::Top,
            320,
            24,
        );
        assert_eq!(surface.primary_label.text().as_str(), "Fcitx5 输入法");
        assert_eq!(surface.tech_id_badge.text().as_str(), "fcitx5");
        assert!(surface.tech_id_badge.property::<bool>("visible"));
        assert_eq!(
            surface.secondary_label.text().as_str(),
            "键盘 - 英语（美国） · 左键打开 · 右键菜单"
        );
        assert!(surface.secondary_label.property::<bool>("visible"));

        // Regression guard: window default size MUST reflect full measured natural width,
        // never collapsing ellipsized labels to `(1, 1)` / `"..."`.
        let (wide_w, wide_h) = surface.window.default_size();
        assert!(
            wide_w >= 140,
            "expected readable 2-line tooltip width >= 140px (not collapsed ellipsis), got {wide_w}px"
        );
        assert!(wide_h >= 26, "expected readable 2-line tooltip height, got {wide_h}px");

        // Gliding to a compact primary-only item hides tech_id & secondary and shrinks cleanly.
        let compact = RailTooltipCopy::new("AI 助手", None, None);
        apply_tooltip_presentation(
            &surface.window,
            &surface.pill,
            &surface.primary_label,
            &surface.tech_id_badge,
            &surface.secondary_label,
            &surface.last_edge,
            &compact,
            DockEdge::Top,
            480,
            24,
        );
        assert!(!surface.tech_id_badge.property::<bool>("visible"));
        assert!(!surface.secondary_label.property::<bool>("visible"));
        let (compact_w, _) = surface.window.default_size();
        assert!(
            compact_w >= 64 && compact_w < wide_w,
            "expected compact tooltip ({compact_w}px) to shrink cleanly below wide tooltip ({wide_w}px)"
        );
        surface.hide_immediately();
    });
}

#[test]
fn tooltip_margins_bottom_right_and_oversized_pill_clamp_safely() {
    let (bot_cross, bot_left) =
        compute_tooltip_margins(DockEdge::Bottom, 8, 1058, 1920, 1080, 200, 48);
    assert_eq!(bot_cross, TOOLTIP_RAIL_GAP_PX);
    assert_eq!(bot_left, TOOLTIP_EDGE_CLAMP_PX);

    let (_, bot_right) =
        compute_tooltip_margins(DockEdge::Bottom, 1915, 1058, 1920, 1080, 200, 48);
    assert_eq!(bot_right, 1920 - 200 - TOOLTIP_EDGE_CLAMP_PX);

    let (right_cross, right_top) =
        compute_tooltip_margins(DockEdge::Right, 1896, 10, 1920, 1080, 200, 48);
    assert_eq!(right_cross, TOOLTIP_RAIL_GAP_PX);
    assert_eq!(right_top, TOOLTIP_EDGE_CLAMP_PX);

    let (_, right_bot) =
        compute_tooltip_margins(DockEdge::Right, 1896, 1070, 1920, 1080, 200, 48);
    assert_eq!(right_bot, 1080 - 48 - TOOLTIP_EDGE_CLAMP_PX);

    // Oversized tooltip pill larger than monitor must clamp to edge gap without underflow.
    let (ov_cross, ov_main) =
        compute_tooltip_margins(DockEdge::Top, 100, 20, 320, 240, 500, 300);
    assert_eq!(ov_cross, TOOLTIP_RAIL_GAP_PX);
    assert_eq!(ov_main, TOOLTIP_EDGE_CLAMP_PX);
}

#[test]
fn resolve_stage_rail_tooltip_handles_unknown_malformed_and_bidi_keys() {
    let store = StateStore::open_in_memory().unwrap();
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.snapshot.locale = UiLocale::EnUs;

    for key in [
        "",
        "nonexistent-widget",
        "ws:",
        "ws:abc",
        "tray:",
        "tray::1.999/missing",
        "app:missing-id",
        "ai\u{202e}",
        "ws:1\n2",
    ] {
        assert!(
            resolve_stage_rail_tooltip_rich(&model, key).is_none(),
            "unexpected tooltip for {key:?}"
        );
        assert!(resolve_stage_rail_tooltip(&model, key).is_none());
    }
}

#[test]
fn running_app_and_tray_identity_handle_missing_fields_and_unicode() {
    use niridesk_sys::NiriWindowLayout;

    let win = NiriWindow {
        id: 42,
        title: None,
        app_id: None,
        pid: None,
        workspace_id: None,
        is_focused: false,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    };
    let copy = resolve_running_app_identity(&win, 0, None, &[], UiLocale::EnUs);
    assert!(!copy.primary.is_empty());

    let unicode_tray = make_tray(
        ":1.90/StatusNotifierItem",
        "custom_status_icon_x",
        "  日本語アプリ  ",
        "Title",
        "Title",
        Some(900),
        Some("unicode-app"),
    );
    let tray_copy = resolve_tray_item_identity(&unicode_tray, &[], UiLocale::ZhCn);
    assert!(!tray_copy.primary.is_empty());

    let formatted = format_gtk4_fallback_tooltip(&RailTooltipCopy::new(
        "App \u{200b}名",
        Some(String::new()),
        Some(String::new()),
    ));
    assert!(formatted.contains("App"));
}
