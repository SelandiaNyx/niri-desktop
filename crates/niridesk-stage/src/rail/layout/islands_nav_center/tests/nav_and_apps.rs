//! Unit tests for rail text sanitization, capsule measurement, and `nav`/`apps` islands.

use niridesk_protocol::stage::StageRailState;

use super::super::super::build_rail_scene_layout;
use super::super::super::types::{RailHitTarget, RailSceneLayout, rail_edge_margin_px};
use super::super::{measure_capsule_span, sanitize_rail_text};
use super::{app, assert_no_bidi_or_control_texts, base_icons, hitbox_rect, test_theme, ws};
use crate::cli::StageEdge;
use crate::layout::IntRect;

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
