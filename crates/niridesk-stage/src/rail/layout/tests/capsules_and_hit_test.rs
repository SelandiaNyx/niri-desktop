//! Cast pill, configurable modules/capsules, sanitization, and clamping unit tests.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_protocol::stage::{StageRailApp, StageRailState, StageRailTrayItem, StageRailWorkspace};

use super::super::*;
use super::sample_state;
use crate::cli::StageEdge;

#[test]
fn cast_pill_has_zero_footprint_when_idle_and_renders_when_active() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    let idle = sample_state("floating_islands", "top");
    let idle_scene = build_rail_scene_layout(
        &idle,
        &theme,
        StageEdge::Top,
        1920,
        1080,
        margin,
        14,
        None,
        0.0,
    );
    assert!(
        !idle_scene
            .hit_boxes
            .iter()
            .any(|b| b.target == RailHitTarget::CastPill),
        "cast pill must have zero footprint when active_cast_count == 0"
    );

    let mut active = idle;
    active.active_cast_count = 1;
    active.active_cast_dynamic = true;
    active.active_cast_label = Some("WIN".to_string());
    let active_scene = build_rail_scene_layout(
        &active,
        &theme,
        StageEdge::Top,
        1920,
        1080,
        margin,
        14,
        None,
        0.0,
    );
    assert!(
        active_scene
            .hit_boxes
            .iter()
            .any(|b| b.target == RailHitTarget::CastPill),
        "cast pill hit-box must exist when active_cast_count > 0"
    );
    assert!(active_scene.texts.iter().any(|t| t.text == "WIN"));
}

#[test]
fn configurable_rail_hides_modules_reorders_controls_and_places_capsules() {
    use niridesk_protocol::stage::StageRailCapsule;

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    let mut st = sample_state("floating_islands", "top");
    st.show_workspaces = false;
    st.show_running_apps = false;
    st.show_telemetry = false;
    st.show_tray = false;
    st.show_perf_button = false;
    st.show_ai_button = false;
    st.end_controls_order = vec![
        "notif".into(),
        "vol".into(),
        "net".into(),
        "bt".into(),
        "batt".into(),
        "perf".into(),
    ];
    st.custom_capsules = vec![StageRailCapsule {
        id: "ollama".into(),
        text: "AI ●".into(),
        active: true,
        warn: false,
    }];

    let scene = build_rail_scene_layout(
        &st,
        &theme,
        StageEdge::Top,
        1920,
        1080,
        margin,
        14,
        None,
        0.0,
    );
    assert!(
        !scene.geometry.pills.iter().any(|p| p.id == "apps"),
        "apps island must collapse when show_running_apps=false"
    );
    assert!(
        !scene.geometry.pills.iter().any(|p| p.id == "telemetry"),
        "telemetry island must collapse when both telemetry & tray are disabled"
    );
    assert!(
        !scene
            .hit_boxes
            .iter()
            .any(|b| matches!(b.target, RailHitTarget::Workspace(_))),
        "workspace hit-boxes must be omitted when show_workspaces=false"
    );
    assert!(
        !scene
            .hit_boxes
            .iter()
            .any(|b| b.target == RailHitTarget::PerfMode || b.target == RailHitTarget::AiDrawer)
    );
    let notif_x = scene
        .hit_boxes
        .iter()
        .find(|b| b.target == RailHitTarget::Notifications)
        .expect("notif hitbox")
        .rect
        .x;
    let vol_x = scene
        .hit_boxes
        .iter()
        .find(|b| b.target == RailHitTarget::Volume)
        .expect("vol hitbox")
        .rect
        .x;
    assert!(notif_x < vol_x, "reordered notif must precede vol");
    assert!(scene.hit_boxes.iter().any(|b| {
        matches!(&b.target, RailHitTarget::CustomCapsule(id) if id == "ollama")
    }));
}

#[test]
fn tray_fallback_badge_strips_bidi_and_control_chars() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let mut st = sample_state("floating_islands", "top");
    st.show_tray = true;
    st.tray_items = vec![
        StageRailTrayItem {
            item_id: ":1.1/SNI".to_string(),
            label: "\u{202E}\u{2066}\u{0007}".to_string(),
            has_menu: false,
            icon_hash: 0,
        },
        StageRailTrayItem {
            item_id: ":1.2/SNI".to_string(),
            label: "\u{202E}X\u{0007}Y\u{2069}".to_string(),
            has_menu: false,
            icon_hash: 0,
        },
    ];
    let scene = build_rail_scene_layout(&st, &theme, StageEdge::Top, 1920, 1080, 8, 14, None, 0.0);
    assert!(scene.texts.iter().any(|t| t.text == "XY"));
    assert!(!scene.texts.iter().any(|t| t.text.contains('\u{202E}') || t.text.contains('\u{0007}')));
}

#[test]
fn non_finite_ws_slide_offset_matches_zero_and_extreme_slides_clamp() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    for edge in [StageEdge::Top, StageEdge::Left] {
        let st = sample_state("floating_islands", edge.as_str());
        let base = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        for offset in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let s = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, offset);
            assert_eq!((&s.geometry, &s.fills, &s.texts, &s.hit_boxes), (&base.geometry, &base.fills, &base.texts, &base.hit_boxes));
        }
        let pos_ref = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 4.0);
        let pos_huge = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 10_000.0);
        assert_eq!((&pos_huge.fills, &pos_huge.texts), (&pos_ref.fills, &pos_ref.texts));
        let neg_ref = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, -4.0);
        let neg_huge = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, -10_000.0);
        assert_eq!((&neg_huge.fills, &neg_huge.texts), (&neg_ref.fills, &neg_ref.texts));
        assert!(base.hit_box_at(f64::NAN, 0.0).is_none());
        assert!(base.hit_box_at(0.0, f64::INFINITY).is_none());
        assert!(base.hit_target(f64::NEG_INFINITY, f64::NAN).is_none());
    }
}

#[test]
fn tiny_and_negative_dimensions_clamp_safely_all_4_edges() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let cases = [(1, 1, -50, -50), (i32::MIN, i32::MIN, i32::MIN, i32::MIN), (0, -100, 999, 999)];
    for style in ["floating_islands", "unified_spine"] {
        for edge in StageEdge::ALL {
            let cross = rail_cross_thickness_px(&theme, edge);
            let st = sample_state(style, edge.as_str());
            for (w, h, raw_margin, raw_pad) in cases {
                let (em, ep) = (raw_margin.clamp(0, 64), raw_pad.clamp(0, 64));
                let excl = cross + em;
                let s = build_rail_scene_layout(&st, &theme, edge, w, h, raw_margin, raw_pad, None, f32::NAN);
                assert_eq!((s.geometry.margin_px, s.geometry.shadow_pad_px, s.geometry.exclusive_zone), (em, ep, excl));
                let expected_size = if edge.is_vertical() { (excl + ep, 240) } else { (320, excl + ep) };
                assert_eq!((s.geometry.surface_width, s.geometry.surface_height), expected_size);
                assert!(!s.geometry.pills.is_empty());
                assert!(s.geometry.pills.iter().all(|p| !p.rect.is_empty() && p.radius_px.is_finite()));
                assert!(s.fills.iter().all(|f| f.rgba.iter().all(|c| c.is_finite())));
                assert!(s.meters.iter().all(|m| m.fill_fraction.is_finite()));
            }
        }
    }
}

#[test]
fn shadow_pad_never_alters_exclusive_zone_and_pills_stay_disjoint_all_edges() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    for style in ["floating_islands", "unified_spine"] {
        for edge in StageEdge::ALL {
            let excl = rail_cross_thickness_px(&theme, edge) + margin;
            let st = sample_state(style, edge.as_str());
            for (w, h) in [(1920, 1080), (800, 600)] {
                for pad in [0, 14, 64] {
                    let s = build_rail_scene_layout(&st, &theme, edge, w, h, margin, pad, None, 0.0);
                    assert_eq!((s.geometry.exclusive_zone, s.geometry.shadow_pad_px), (excl, pad));
                    let cross = if edge.is_vertical() { s.geometry.surface_width } else { s.geometry.surface_height };
                    assert_eq!(cross, excl + pad);
                    let inputs: Vec<_> = s.geometry.pills.iter().map(|p| p.rect).collect();
                    assert_eq!(s.geometry.build_input_rects(), inputs);
                    assert!(!s.geometry.build_squircle_blur_rects(4.0).is_empty());
                    assert!(s.geometry.pills.iter().all(|p| !p.rect.is_empty()));
                    for pair in s.geometry.pills.windows(2) {
                        let (a, b) = (pair[0].rect, pair[1].rect);
                        assert!(!a.intersects(b), "{style} {edge:?} {w}x{h} pad={pad}");
                        let gap = if edge.is_vertical() { b.y - a.bottom() } else { b.x - a.right() };
                        assert!(gap >= 8, "gap={gap} on {style} {edge:?} {w}x{h}");
                    }
                }
            }
        }
    }
}

#[test]
fn empty_state_and_overflow_counts_stay_bounded_without_overlap() {
    use niridesk_protocol::stage::StageRailCapsule;

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    for style in ["floating_islands", "unified_spine"] {
        for edge in StageEdge::ALL {
            let empty_st = StageRailState { rail_style: style.to_string(), ..StageRailState::default() };
            let empty = build_rail_scene_layout(&empty_st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
            assert_eq!(empty.geometry.exclusive_zone, rail_cross_thickness_px(&theme, edge) + margin);
            assert!(!empty.geometry.pills.is_empty());
            assert!(empty.geometry.pills.windows(2).all(|p| !p[0].rect.intersects(p[1].rect)));
        }
    }
    for edge in [StageEdge::Top, StageEdge::Left] {
        let mut st = sample_state("floating_islands", edge.as_str());
        st.workspaces = (0..25_u8).map(|i| StageRailWorkspace {
            id: u64::from(i) + 1, idx: i + 1, name: None, active: i == 0, occupied: true, column_count: 2,
        }).collect();
        st.apps = (0..25_u64).map(|i| StageRailApp {
            window_id: 200 + i, app_id: format!("App{i}"), title: format!("Win{i}"),
            label: format!("A{i}"), focused: i == 0, window_count: 3, icon_hash: Some(0x3000 + i),
        }).collect();
        st.tray_items = (0..25_u64).map(|i| StageRailTrayItem {
            item_id: format!(":1.{i}/SNI"), label: format!("T{i}"), has_menu: true, icon_hash: 0x4000 + i,
        }).collect();
        st.custom_capsules = (0..10).map(|i| StageRailCapsule {
            id: format!("cap{i}"), text: format!("C{i}"), active: true, warn: false,
        }).collect();
        st.unread_notifications = 500;
        st.active_cast_count = 99;
        let s = build_rail_scene_layout(&st, &theme, edge, 1920, 1080, margin, 14, None, 0.0);
        let ws_n = s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::Workspace(_))).count();
        let app_n = s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::AppWindow(_))).count();
        let tray_n = s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::TrayItem(_))).count();
        let cap_n = s.hit_boxes.iter().filter(|b| matches!(b.target, RailHitTarget::CustomCapsule(_))).count();
        assert!(ws_n <= 10 && app_n <= 8 && tray_n <= 8 && cap_n <= 4);
        assert!(s.texts.iter().any(|t| t.text == "99"));
        assert!(s.geometry.pills.windows(2).all(|p| !p[0].rect.intersects(p[1].rect)));
    }
}
