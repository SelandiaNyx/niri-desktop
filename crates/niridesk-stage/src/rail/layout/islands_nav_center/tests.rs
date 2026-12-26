//! Pure unit tests for `rail::layout::islands_nav_center` (`nav`, `apps`, and `center` islands).

use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use niridesk_ipc::stage::{
    StageRailApp, StageRailCapsule, StageRailState, StageRailUiIcon, StageRailWorkspace,
};

use super::super::build_rail_scene_layout;
use super::super::types::{RailHitTarget, RailMeterAxis, RailSceneLayout, rail_edge_margin_px};
use super::{measure_capsule_span, sanitize_rail_text};
use crate::cli::StageEdge;
use crate::layout::IntRect;
use crate::sanitize::is_bidi_or_invisible_format;

fn test_theme() -> ResolvedTheme {
    default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
}

fn base_icons() -> Vec<StageRailUiIcon> {
    [("brand", 0xB001_u64), ("media", 0xB002), ("mic_muted", 0xB003), ("awake", 0xB004)]
        .into_iter()
        .map(|(slot, icon_hash)| StageRailUiIcon { slot: slot.into(), icon_hash })
        .collect()
}

fn ws(idx: u8, name: Option<&str>, active: bool, occupied: bool, column_count: u8) -> StageRailWorkspace {
    StageRailWorkspace {
        id: u64::from(idx),
        idx,
        name: name.map(str::to_string),
        active,
        occupied,
        column_count,
    }
}

fn app(
    window_id: u64,
    app_id: &str,
    label: &str,
    focused: bool,
    window_count: u8,
    icon_hash: Option<u64>,
) -> StageRailApp {
    StageRailApp {
        window_id,
        app_id: app_id.into(),
        title: format!("Title {window_id}"),
        label: label.into(),
        focused,
        window_count,
        icon_hash,
    }
}

fn pill_rect(scene: &RailSceneLayout, id: &str) -> IntRect {
    scene.geometry.pills.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("missing pill {id}")).rect
}

fn hitbox_rect(scene: &RailSceneLayout, target: &RailHitTarget) -> IntRect {
    scene
        .hit_boxes
        .iter()
        .find(|b| &b.target == target)
        .unwrap_or_else(|| panic!("missing hitbox {target:?}"))
        .rect
}

fn contains_rect(outer: IntRect, inner: IntRect) -> bool {
    !outer.is_empty()
        && !inner.is_empty()
        && inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

fn app_indicator_belongs_to_cell(cell: IntRect, ind: IntRect, vertical: bool) -> bool {
    if vertical {
        ind.y >= cell.y && ind.bottom() <= cell.bottom() && ind.x < cell.x && cell.x - ind.x <= 8
    } else {
        ind.x >= cell.x
            && ind.right() <= cell.right()
            && ind.bottom() >= cell.bottom()
            && ind.y - cell.bottom() <= 4
    }
}

fn count_app_pips_in(scene: &RailSceneLayout, cell: IntRect, vertical: bool) -> usize {
    scene
        .fills
        .iter()
        .filter(|f| {
            f.rect.width == 3
                && f.rect.height == 3
                && (f.radius_px - 1.5).abs() < f32::EPSILON
                && app_indicator_belongs_to_cell(cell, f.rect, vertical)
        })
        .count()
}

fn count_pips_in(scene: &RailSceneLayout, bounds: IntRect) -> usize {
    scene
        .fills
        .iter()
        .filter(|f| {
            f.rect.width == 3
                && f.rect.height == 3
                && (f.radius_px - 1.5).abs() < f32::EPSILON
                && bounds.intersects(f.rect)
        })
        .count()
}

fn assert_no_bidi_or_control_texts(scene: &RailSceneLayout) {
    for draw in &scene.texts {
        assert!(
            !draw.text.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c)),
            "unsanitized text leaked into draw list: {:?}",
            draw.text
        );
    }
}

fn assert_all_hitboxes_disjoint(scene: &RailSceneLayout, ctx: &str) {
    for i in 0..scene.hit_boxes.len() {
        for j in (i + 1)..scene.hit_boxes.len() {
            let (a, b) = (&scene.hit_boxes[i], &scene.hit_boxes[j]);
            assert!(
                !a.rect.intersects(b.rect),
                "{ctx}: hitbox overlap {:?} ({:?}) vs {:?} ({:?})",
                a.target,
                a.rect,
                b.target,
                b.rect
            );
        }
    }
}

fn rich_state(edge: StageEdge) -> StageRailState {
    StageRailState {
        rail_visible: true,
        rail_style: "floating_islands".into(),
        dock_edge: edge.as_str().into(),
        workspaces: vec![
            ws(1, Some("Dev"), true, true, 3),
            ws(2, Some("Web"), false, true, 1),
            ws(3, None, false, false, 0),
        ],
        apps: vec![
            app(10, "alacritty", "AL", true, 1, Some(0x1010)),
            app(20, "firefox", "FF", false, 2, Some(0x2020)),
            app(30, "zed", "ZD", false, 4, None),
        ],
        clock_primary: "14:25".into(),
        clock_secondary: Some("Fri".into()),
        recording_active: true,
        recording_label: Some("01:12".into()),
        active_cast_count: 2,
        active_cast_dynamic: true,
        active_cast_label: Some("WIN".into()),
        focus_timer_label: Some("25:00".into()),
        show_media_capsule: true,
        media_present: true,
        media_playing: true,
        media_label: Some("Track".into()),
        media_progress_permille: Some(450),
        show_activity_dots: true,
        mic_muted: true,
        idle_inhibited: true,
        custom_capsules: vec![
            StageRailCapsule { id: "cap_a".into(), text: "AI".into(), active: true, warn: false },
            StageRailCapsule { id: "cap_w".into(), text: "TEMP".into(), active: false, warn: true },
        ],
        show_telemetry: true,
        show_tray: false,
        wireless_battery_pct: Some(80),
        unread_notifications: 2,
        ui_icons: base_icons(),
        ..StageRailState::default()
    }
}

#[test]
fn sanitize_rail_text_strips_bidi_controls_and_caps_length() {
    assert_eq!(sanitize_rail_text("  CPU\u{202E}\u{0007}\n42%  ", 16), "CPU42%");
    assert_eq!(sanitize_rail_text("甲乙丙丁戊己", 3), "甲乙丙");
    assert_eq!(sanitize_rail_text("\u{2066}\u{2069}\t", 8), "");
    assert_eq!(
        sanitize_rail_text("\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{FEFF}OK", 8),
        "OK"
    );
    // Leading whitespace (ASCII + NBSP + Bidi/control mix) must not eat into `max_chars`.
    assert_eq!(sanitize_rail_text("    ABCDE", 3), "ABC");
    assert_eq!(sanitize_rail_text("\u{202E} \u{00A0}\u{200B}  OK!", 3), "OK!");
    // Internal whitespace is preserved and counted; trailing whitespace trimmed after cap.
    assert_eq!(sanitize_rail_text("  a b  ", 3), "a b");
    assert_eq!(sanitize_rail_text("  a   b", 3), "a");
    assert_eq!(sanitize_rail_text("   hello", 0), "");
    assert_eq!(sanitize_rail_text("  \u{00A0}\t\u{200B}  ", 4), "");
}

#[test]
fn measure_capsule_span_is_bounded_and_overflow_safe_on_huge_input() {
    assert_eq!(measure_capsule_span("anything", true), 24);
    assert_eq!(measure_capsule_span("", false), 44);
    assert_eq!(measure_capsule_span("ab", false), 44);
    assert_eq!(measure_capsule_span("12345", false), 49);
    assert_eq!(measure_capsule_span("中文字体测试一二三四", false), 112);

    let huge = "中".repeat(100_000);
    assert_eq!(measure_capsule_span(&huge, false), 112);

    let bidi_only = "\u{202E}".repeat(100);
    assert_eq!(measure_capsule_span(&bidi_only, false), 44);
}

#[test]
fn nav_island_4_edges_brand_labels_hover_and_pip_orientation() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);
    let hover_ws3 = RailHitTarget::Workspace(3);

    for edge in StageEdge::ALL {
        let st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: vec![
                ws(1, Some("Work"), true, true, 3),
                ws(2, Some("Chat"), false, true, 1),
                ws(3, None, false, false, 0),
                ws(4, None, false, false, 0),
            ],
            apps: Vec::new(),
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let scene = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, Some(&hover_ws3), 0.0);

        let brand = scene.icons.iter().find(|ic| ic.icon_hash == 0xB001).expect("brand icon");
        if edge.is_vertical() {
            assert_eq!((brand.rect.width, brand.rect.height), (28, 28));
            assert!(scene.texts.iter().any(|t| t.text == "1·"));
        } else {
            assert_eq!((brand.rect.width, brand.rect.height), (40, 20));
            assert!(scene.texts.iter().any(|t| t.text == "1·Wor"));
        }
        assert!(scene.texts.iter().any(|t| t.text == "2·"));
        assert!(scene.texts.iter().any(|t| t.text == "3"));
        assert!(!scene.texts.iter().any(|t| t.text == "4"));
        let ws4_rect = hitbox_rect(&scene, &RailHitTarget::Workspace(4));
        assert!(scene.fills.iter().any(|f| f.rect.width == 6 && f.rect.height == 6 && ws4_rect.intersects(f.rect)));

        let ws1_rect = hitbox_rect(&scene, &RailHitTarget::Workspace(1));
        let pips: Vec<IntRect> = scene
            .fills
            .iter()
            .filter(|f| f.rect.width == 3 && f.rect.height == 3 && ws1_rect.intersects(f.rect))
            .map(|f| f.rect)
            .collect();
        assert_eq!(pips.len(), 3, "edge={edge:?}");
        if edge.is_vertical() {
            assert!(pips.windows(2).all(|p| p[0].y == p[1].y && p[0].x < p[1].x));
        } else {
            assert!(pips.windows(2).all(|p| p[0].x == p[1].x && p[0].y < p[1].y));
        }

        let mut hidden = st;
        hidden.show_workspaces = false;
        let hs = build_rail_scene_layout(&hidden, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        assert!(hs.hit_boxes.iter().any(|b| b.target == RailHitTarget::Launcher));
        assert!(!hs.hit_boxes.iter().any(|b| matches!(b.target, RailHitTarget::Workspace(_))));
    }
}

#[test]
fn nav_island_bidi_and_long_workspace_names_sanitize_and_cap() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);
    let long_bidi = format!("\u{202E}\u{0007}{}\u{2066}", "甲乙丙丁戊己".repeat(800));

    for edge in [StageEdge::Top, StageEdge::Left] {
        let st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: vec![
                ws(1, Some(&long_bidi), true, true, 1),
                ws(2, Some("\u{202E}\u{2066}\u{0007}   "), false, true, 1),
            ],
            apps: Vec::new(),
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let scene = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        assert_no_bidi_or_control_texts(&scene);
        assert!(scene.texts.iter().any(|t| t.text == if edge.is_vertical() { "1·" } else { "1·甲乙丙" }));
        assert!(scene.texts.iter().any(|t| t.text == "2"));
        assert!(!scene.texts.iter().any(|t| t.text == "2·"));

        let mut active_bidi = st;
        active_bidi.workspaces[0].name = Some("\u{200B}\u{FEFF}\u{000A}".into());
        let bidi_scene = build_rail_scene_layout(&active_bidi, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        assert_no_bidi_or_control_texts(&bidi_scene);
        assert!(bidi_scene.texts.iter().any(|t| t.text == "1"));
        assert!(!bidi_scene.texts.iter().any(|t| t.text == "1·"));
    }
}

#[test]
fn nav_island_zero_and_max_workspace_and_column_counts() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);

    for edge in [StageEdge::Top, StageEdge::Left] {
        let zero_st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: Vec::new(),
            apps: Vec::new(),
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let zs = build_rail_scene_layout(&zero_st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        assert!(zs.hit_boxes.iter().any(|b| b.target == RailHitTarget::Launcher));
        assert!(!zs.hit_boxes.iter().any(|b| matches!(b.target, RailHitTarget::Workspace(_))));

        let many_st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: (1..=20_u8).map(|i| ws(i, None, i == 1, true, 2)).collect(),
            apps: Vec::new(),
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let ms = build_rail_scene_layout(&many_st, &theme, edge, 3072, 1728, margin, 14, None, 0.0);
        let ws_n = ms.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::Workspace(_))).count();
        assert_eq!(ws_n, 10, "workspaces must cap at 10 on {edge:?}");

        for (cols, expected_pips) in [(0_u8, 0), (1, 0), (2, 2), (4, 4), (u8::MAX, 4)] {
            let st = StageRailState {
                dock_edge: edge.as_str().into(),
                workspaces: vec![ws(1, None, true, true, cols)],
                apps: Vec::new(),
                show_telemetry: false,
                ui_icons: base_icons(),
                ..StageRailState::default()
            };
            let s = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
            assert_eq!(count_pips_in(&s, hitbox_rect(&s, &RailHitTarget::Workspace(1))), expected_pips);
        }
    }
}

#[test]
fn apps_island_4_edges_icons_monogram_fallback_and_window_pips() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);

    for edge in StageEdge::ALL {
        let st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: vec![ws(1, None, true, true, 1)],
            apps: vec![
                app(1, "alacritty", "AL", true, 1, Some(0xAAAA)),
                app(2, "zen", "\u{202E}ABCD\u{0007}", false, 2, Some(0)),
                app(3, "\u{2066}firefox", "\u{202E}\u{0007}", false, 3, None),
                app(4, "\u{202E}\u{0007}", "", false, 1, None),
                app(5, "中文", "", false, 1, None),
            ],
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let scene = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        assert_no_bidi_or_control_texts(&scene);

        let a1 = hitbox_rect(&scene, &RailHitTarget::AppWindow(1));
        assert!(scene.icons.iter().any(|ic| ic.icon_hash == 0xAAAA));
        let (bw, bh) = if edge.is_vertical() { (3, 14) } else { (12, 3) };
        assert!(scene.fills.iter().any(|f| {
            f.rect.width == bw && f.rect.height == bh && app_indicator_belongs_to_cell(a1, f.rect, edge.is_vertical())
        }));
        for expected in ["ABC", "F", "·", "中"] {
            assert!(scene.texts.iter().any(|t| t.text == expected), "missing {expected} on {edge:?}");
        }

        let a3 = hitbox_rect(&scene, &RailHitTarget::AppWindow(3));
        let pips: Vec<IntRect> = scene
            .fills
            .iter()
            .filter(|f| {
                f.rect.width == 3 && f.rect.height == 3 && app_indicator_belongs_to_cell(a3, f.rect, edge.is_vertical())
            })
            .map(|f| f.rect)
            .collect();
        assert_eq!(pips.len(), 3, "edge={edge:?}");
        if edge.is_vertical() {
            assert!(pips.windows(2).all(|p| p[0].x == p[1].x && p[0].y < p[1].y));
        } else {
            assert!(pips.windows(2).all(|p| p[0].y == p[1].y && p[0].x < p[1].x));
        }
    }
}

#[test]
fn apps_island_zero_and_max_counts_clamp_cleanly() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);

    for edge in [StageEdge::Top, StageEdge::Left] {
        let zero_st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: vec![ws(1, None, true, false, 0)],
            apps: Vec::new(),
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let zs = build_rail_scene_layout(&zero_st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        assert!(!zs.geometry.pills.iter().any(|p| p.id == "apps"));
        assert!(!zs.hit_boxes.iter().any(|b| matches!(b.target, RailHitTarget::AppWindow(_))));

        let many_st = StageRailState {
            dock_edge: edge.as_str().into(),
            workspaces: vec![ws(1, None, true, true, 1)],
            apps: (1..=15_u64).map(|i| app(i, "app", "A", i == 1, 1, Some(0x5000 + i))).collect(),
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let ms = build_rail_scene_layout(&many_st, &theme, edge, 3072, 1728, margin, 14, None, 0.0);
        let app_n = ms.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::AppWindow(_))).count();
        assert_eq!(app_n, 8, "apps must cap at max_apps_budget=8 on {edge:?}");

        let (bw, bh) = if edge.is_vertical() { (3, 14) } else { (12, 3) };
        for (wc, expected_pips, expect_bar) in [(0_u8, 0, true), (1, 0, true), (2, 2, false), (4, 4, false), (u8::MAX, 4, false)] {
            let st = StageRailState {
                dock_edge: edge.as_str().into(),
                workspaces: vec![ws(1, None, true, true, 1)],
                apps: vec![app(1, "foc", "F", true, wc, Some(0x6001)), app(2, "bg", "B", false, 0, Some(0x6002))],
                show_telemetry: false,
                ui_icons: base_icons(),
                ..StageRailState::default()
            };
            let s = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
            let foc = hitbox_rect(&s, &RailHitTarget::AppWindow(1));
            let bg = hitbox_rect(&s, &RailHitTarget::AppWindow(2));
            assert_eq!(count_app_pips_in(&s, foc, edge.is_vertical()), expected_pips);
            let has_bar = s.fills.iter().any(|f| {
                f.rect.width == bw && f.rect.height == bh && app_indicator_belongs_to_cell(foc, f.rect, edge.is_vertical())
            });
            assert_eq!(has_bar, expect_bar);
            assert_eq!(count_app_pips_in(&s, bg, edge.is_vertical()), 0);
            assert!(!s.fills.iter().any(|f| {
                f.rect.width == bw && f.rect.height == bh && app_indicator_belongs_to_cell(bg, f.rect, edge.is_vertical())
            }));
        }
    }
}

#[test]
fn center_island_4_edges_clock_activity_media_and_capsules() {
    let theme = test_theme();
    let r = &theme.roles;
    let margin = rail_edge_margin_px(&theme);
    let on_accent_u8 = [r.on_accent.r, r.on_accent.g, r.on_accent.b, 255];

    for edge in StageEdge::ALL {
        let mut st = rich_state(edge);
        st.show_telemetry = false;
        st.custom_capsules = (0..6)
            .map(|i| StageRailCapsule {
                id: format!("c{i}"),
                text: format!("CAP{i}X"),
                active: i == 0,
                warn: i == 1,
            })
            .collect();
        let s = build_rail_scene_layout(&st, &theme, edge, 3072, 1728, margin, 14, Some(&RailHitTarget::CastPill), 0.0);

        if edge.is_vertical() {
            for t in ["14", "25", "Fri", "●", "2", "CA"] {
                assert!(s.texts.iter().any(|d| d.text == t), "missing {t} on {edge:?}");
            }
            assert!(!s.texts.iter().any(|d| d.text == "Track"));
        } else {
            for t in ["14:25 · Fri", "● 01:12", "WIN", "Track", "CAP0X"] {
                assert!(s.texts.iter().any(|d| d.text == t), "missing {t} on {edge:?}");
            }
        }
        let cast_rect = hitbox_rect(&s, &RailHitTarget::CastPill);
        assert_eq!(s.texts.iter().find(|t| t.rect == cast_rect).expect("cast text").color_rgba, on_accent_u8);
        assert!(s.hit_boxes.iter().any(|b| b.target == RailHitTarget::QuickDeck));
        for h in [0xB002_u64, 0xB003, 0xB004] {
            assert!(s.icons.iter().any(|ic| ic.icon_hash == h));
        }
        assert_eq!(s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::CustomCapsule(_))).count(), 4);

        assert_eq!(s.meters.len(), 1);
        assert_eq!(s.meters[0].axis, RailMeterAxis::Horizontal);
        assert!((s.meters[0].fill_fraction - 0.45).abs() < 1e-4);

        st.media_progress_permille = Some(u16::MAX);
        st.show_activity_dots = false;
        let clamped = build_rail_scene_layout(&st, &theme, edge, 3072, 1728, margin, 14, None, 0.0);
        assert!((clamped.meters[0].fill_fraction - 1.0).abs() < 1e-4);
        assert!(!clamped.icons.iter().any(|ic| ic.icon_hash == 0xB003 || ic.icon_hash == 0xB004));
    }

    let mut simple = rich_state(StageEdge::Left);
    simple.clock_primary = "NOON".into();
    simple.clock_secondary = None;
    let ss = build_rail_scene_layout(&simple, &theme, StageEdge::Left, 1920, 1080, margin, 14, None, 0.0);
    assert!(ss.texts.iter().any(|t| t.text == "NOON"));
}

#[test]
fn center_island_bidi_and_long_cast_recording_clock_and_capsule_titles() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);
    let long_cast = format!("\u{202E}\u{0007}{}\u{2069}", "X".repeat(80));
    let long_rec = format!("\u{2066}{}\u{000A}", "R".repeat(40));
    let long_cap = format!("\u{202E}{}\u{0007}", "Z".repeat(80));

    for edge in [StageEdge::Top, StageEdge::Left] {
        let st = StageRailState {
            dock_edge: edge.as_str().into(),
            clock_primary: "12\u{202E}:34\u{0007}".into(),
            clock_secondary: Some("\u{2066}Mon\u{2069}".into()),
            recording_active: true,
            recording_label: Some(long_rec.clone()),
            active_cast_count: u8::MAX,
            active_cast_label: Some(long_cast.clone()),
            show_media_capsule: true,
            media_present: true,
            media_label: Some(" \u{202E}\u{0007}   ".into()),
            custom_capsules: vec![StageRailCapsule { id: "cap".into(), text: long_cap.clone(), active: false, warn: true }],
            show_telemetry: false,
            ui_icons: base_icons(),
            ..StageRailState::default()
        };
        let s = build_rail_scene_layout(&st, &theme, edge, 3072, 1728, margin, 14, None, 0.0);
        assert_no_bidi_or_control_texts(&s);

        let cast_txt = &s.texts.iter().find(|t| t.rect == hitbox_rect(&s, &RailHitTarget::CastPill)).expect("cast").text;
        let rec_txt = &s.texts.iter().find(|t| t.rect == hitbox_rect(&s, &RailHitTarget::Recording)).expect("rec").text;
        let cap_t = RailHitTarget::CustomCapsule("cap".into());
        let cap_txt = &s.texts.iter().find(|t| t.rect == hitbox_rect(&s, &cap_t)).expect("cap").text;
        let media_rect = hitbox_rect(&s, &RailHitTarget::MediaCapsule);
        assert!(!s.texts.iter().any(|t| media_rect.intersects(t.rect)));

        if edge.is_vertical() {
            assert_eq!((cast_txt.as_str(), rec_txt.as_str(), cap_txt.as_str()), ("9", "●", "ZZ"));
        } else {
            assert_eq!(cast_txt.as_str(), "X".repeat(24));
            assert_eq!(rec_txt.as_str(), format!("● {}", "R".repeat(16)));
            assert_eq!(cap_txt.as_str(), "Z".repeat(32));
        }

        let mut fb = st;
        fb.active_cast_label = Some("\u{202E}\u{0007}".into());
        fb.recording_label = Some("\u{2066}\u{2069}".into());
        let fbs = build_rail_scene_layout(&fb, &theme, edge, 3072, 1728, margin, 14, None, 0.0);
        assert_no_bidi_or_control_texts(&fbs);
        let fb_cast = &fbs.texts.iter().find(|t| t.rect == hitbox_rect(&fbs, &RailHitTarget::CastPill)).expect("fb cast").text;
        let fb_rec = &fbs.texts.iter().find(|t| t.rect == hitbox_rect(&fbs, &RailHitTarget::Recording)).expect("fb rec").text;
        assert_eq!(fb_rec, "●");
        assert_eq!(fb_cast, if edge.is_vertical() { "9" } else { "CAST 255" });

        fb.active_cast_count = 0;
        let idle = build_rail_scene_layout(&fb, &theme, edge, 3072, 1728, margin, 14, None, 0.0);
        assert!(!idle.hit_boxes.iter().any(|b| b.target == RailHitTarget::CastPill));
    }
}

#[test]
fn narrow_monitor_clamps_nav_apps_media_and_custom_capsules() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);

    for edge in StageEdge::ALL {
        for (w, h) in [(320, 240), (100, 100)] {
            let st = StageRailState {
                dock_edge: edge.as_str().into(),
                workspaces: (1..=10_u8).map(|i| ws(i, Some("Name"), i == 1, true, 3)).collect(),
                apps: (1..=8_u64).map(|i| app(i, "app", "A", i == 1, 2, Some(0x7000 + i))).collect(),
                clock_primary: "12:34".into(),
                show_media_capsule: true,
                media_present: true,
                media_label: Some("Very Long Media Track Title".into()),
                custom_capsules: (0..4)
                    .map(|i| StageRailCapsule { id: format!("c{i}"), text: format!("LONG_CAPSULE_{i}"), active: true, warn: false })
                    .collect(),
                show_telemetry: false,
                ui_icons: base_icons(),
                ..StageRailState::default()
            };
            let s = build_rail_scene_layout(&st, &theme, edge, w, h, margin, 14, None, 0.0);
            assert!(s.geometry.pills.iter().all(|p| !p.rect.is_empty()));
            assert!(s.geometry.pills.windows(2).all(|p| !p[0].rect.intersects(p[1].rect)));

            let nav = pill_rect(&s, "nav");
            assert!(s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::Workspace(_))).all(|b| contains_rect(nav, b.rect)));
            if let Some(apps_pill) = s.geometry.pills.iter().find(|p| p.id == "apps") {
                assert!(s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::AppWindow(_))).all(|b| contains_rect(apps_pill.rect, b.rect)));
            }
            let center = pill_rect(&s, "center");
            if let Some(media_hb) = s.hit_boxes.iter().find(|b| b.target == RailHitTarget::MediaCapsule) {
                let media_span = if edge.is_vertical() { media_hb.rect.height } else { media_hb.rect.width };
                assert!(contains_rect(center, media_hb.rect), "media overflows center on {edge:?} {w}x{h}");
                assert!(media_span >= 24, "media span < 24px on {edge:?} {w}x{h}");
                if media_span < 54 {
                    assert!(!s.texts.iter().any(|t| media_hb.rect.intersects(t.rect)));
                }
            }
            assert!(s
                .hit_boxes
                .iter()
                .filter(|b| matches!(
                    b.target,
                    RailHitTarget::Clock
                        | RailHitTarget::Recording
                        | RailHitTarget::CastPill
                        | RailHitTarget::MediaCapsule
                        | RailHitTarget::CustomCapsule(_)
                ))
                .all(|b| contains_rect(center, b.rect)));
        }
    }
}

#[test]
fn narrow_and_partial_center_clamps_all_activity_pills_and_dots_within_center() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);
    let dims = [(320, 240), (480, 360), (640, 480), (800, 600), (1024, 768), (1280, 720)];

    for edge in StageEdge::ALL {
        let st = rich_state(edge);
        let vert = edge.is_vertical();
        for (w, h) in dims {
            let s = build_rail_scene_layout(&st, &theme, edge, w, h, margin, 14, None, 0.0);
            let center = pill_rect(&s, "center");
            let other_pills: Vec<IntRect> = s
                .geometry
                .pills
                .iter()
                .filter(|p| p.id == "telemetry" || p.id == "end")
                .map(|p| p.rect)
                .collect();

            // Check every center-owned hitbox stays inside `center` and disjoint from Islands 4/5.
            // Note: `QuickDeck` exists in both Island 3 (focus timer) and Island 5 (deck button).
            for hb in &s.hit_boxes {
                let is_center_target = matches!(
                    hb.target,
                    RailHitTarget::Clock
                        | RailHitTarget::Recording
                        | RailHitTarget::CastPill
                        | RailHitTarget::MediaCapsule
                        | RailHitTarget::CustomCapsule(_)
                ) || (hb.target == RailHitTarget::QuickDeck
                    && center.intersects(hb.rect));
                if is_center_target {
                    assert!(
                        contains_rect(center, hb.rect),
                        "center hitbox {:?} ({:?}) overflows center {:?} on {edge:?} {w}x{h}",
                        hb.target,
                        hb.rect,
                        center
                    );
                    for op in &other_pills {
                        assert!(
                            !hb.rect.intersects(*op),
                            "center hitbox {:?} overlaps Island 4/5 {:?} on {edge:?} {w}x{h}",
                            hb.target,
                            op
                        );
                    }
                }
            }

            // Activity dots (mic_muted=0xB003, awake=0xB004) and media icon/meter must not leak.
            for ic in s.icons.iter().filter(|ic| matches!(ic.icon_hash, 0xB002..=0xB004)) {
                assert!(
                    contains_rect(center, ic.rect),
                    "center icon {:#x} ({:?}) overflows center {:?} on {edge:?} {w}x{h}",
                    ic.icon_hash,
                    ic.rect,
                    center
                );
            }
            for m in &s.meters {
                if center.intersects(m.track_rect) {
                    assert!(
                        contains_rect(center, m.track_rect),
                        "media meter {:?} overflows center {:?} on {edge:?} {w}x{h}",
                        m.track_rect,
                        center
                    );
                }
            }
            // Clock / activity texts inside center must not bleed onto Islands 4/5.
            if vert {
                for op in &other_pills {
                    assert!(
                        !s.texts.iter().any(|t| (t.text == "14" || t.text == "25" || t.text == "Fri") && t.rect.intersects(*op)),
                        "vertical clock text leaked onto Island 4/5 on {edge:?} {w}x{h}"
                    );
                }
            }
        }
    }
}

#[test]
fn all_pills_and_hitboxes_are_strictly_disjoint_across_4_edges() {
    let theme = test_theme();
    let margin = rail_edge_margin_px(&theme);

    for edge in StageEdge::ALL {
        let st = rich_state(edge);
        for slide in [0.0_f32, 1.0, -1.0] {
            let s = build_rail_scene_layout(&st, &theme, edge, 3072, 1728, margin, 14, None, slide);
            assert_eq!(s.geometry.pills.len(), 5, "edge={edge:?}");
            assert!(s.geometry.pills.windows(2).all(|p| !p[0].rect.intersects(p[1].rect)));
            assert_all_hitboxes_disjoint(&s, &format!("{edge:?} slide={slide}"));

            let (nav, apps, center) = (pill_rect(&s, "nav"), pill_rect(&s, "apps"), pill_rect(&s, "center"));
            for hb in &s.hit_boxes {
                match hb.target {
                    RailHitTarget::Launcher | RailHitTarget::Workspace(_) => assert!(contains_rect(nav, hb.rect)),
                    RailHitTarget::AppWindow(_) => assert!(contains_rect(apps, hb.rect)),
                    RailHitTarget::Clock
                    | RailHitTarget::Recording
                    | RailHitTarget::CastPill
                    | RailHitTarget::MediaCapsule
                    | RailHitTarget::CustomCapsule(_) => assert!(contains_rect(center, hb.rect)),
                    _ => {}
                }
            }
        }
    }
}
