//! 4-edge rail geometry, exclusive zone, and telemetry island unit tests.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_protocol::stage::{StageRailApp, StageRailTrayItem};

use super::super::super::telemetry_cells::{TelemPalette, choose_compact, telem_core_span};
use super::super::*;
use super::sample_state;
use crate::cli::StageEdge;

fn verify_layout_mode(mode: ColorMode) {
    let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    for edge in [
        StageEdge::Left,
        StageEdge::Right,
        StageEdge::Top,
        StageEdge::Bottom,
    ] {
        let expected_cross = rail_cross_thickness_px(&theme, edge);
        let fi = build_rail_scene_layout(
            &sample_state("floating_islands", edge.as_str()),
            &theme,
            edge,
            3072,
            1728,
            margin,
            14,
            None,
            0.0,
        );
        assert_eq!(fi.geometry.exclusive_zone, expected_cross + margin);
        assert_eq!(fi.geometry.pills.len(), 5, "all 5 islands on {edge:?}");
        // 12 symbolic/brand + 1 app + 2 tray = 15 real HiDPI icon sprites.
        assert_eq!(fi.icons.len(), 15, "expected all HiDPI icons on {edge:?}");
        assert_eq!(
            fi.meters.len(),
            3,
            "expected 3 hardware level gauges on {edge:?}"
        );
        // Verify Instrument Strip renders temperatures and dual NET arrows.
        assert!(fi.texts.iter().any(|t| t.text == "54°"));
        assert!(fi.texts.iter().any(|t| t.text.contains('↓')));
        assert!(fi.texts.iter().any(|t| t.text.contains('↑')));
        // Verify horizontal 40×20 brand emblem aspect ratio vs vertical 28×28 lockup.
        let brand_icon = fi.icons[0].rect;
        if edge.is_vertical() {
            assert_eq!((brand_icon.width, brand_icon.height), (28, 28));
        } else {
            assert_eq!((brand_icon.width, brand_icon.height), (40, 20));
        }

        // Verify zero overlap between adjacent pills along major axis.
        for pair in fi.geometry.pills.windows(2) {
            let a = pair[0].rect;
            let b = pair[1].rect;
            if edge.is_vertical() {
                assert!(a.y + a.height < b.y, "vertical pill overlap on {edge:?}");
            } else {
                assert!(a.x + a.width < b.x, "horizontal pill overlap on {edge:?}");
            }
        }

        let us = build_rail_scene_layout(
            &sample_state("unified_spine", edge.as_str()),
            &theme,
            edge,
            3072,
            1728,
            margin,
            14,
            None,
            0.0,
        );
        assert_eq!(us.geometry.pills.len(), 1, "unified spine on {edge:?}");
        assert_eq!(us.geometry.exclusive_zone, expected_cross + margin);
    }
}

#[test]
fn floating_islands_and_unified_spine_preserve_exclusive_zone_and_non_overlap_all_4_edges() {
    verify_layout_mode(ColorMode::Dark);
}

#[test]
fn floating_islands_light_mode_renders_cleanly() {
    verify_layout_mode(ColorMode::Light);
}

#[test]
fn telemetry_meter_axis_follows_edge() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    for edge in [StageEdge::Top, StageEdge::Bottom] {
        let scene = build_rail_scene_layout(
            &sample_state("floating_islands", edge.as_str()),
            &theme,
            edge,
            3072,
            1728,
            margin,
            14,
            None,
            0.0,
        );
        assert_eq!(scene.meters.len(), 3);
        for m in &scene.meters {
            assert_eq!(m.axis, RailMeterAxis::VerticalUp);
            assert_eq!((m.track_rect.width, m.track_rect.height), (3, 22));
        }
    }
    for edge in [StageEdge::Left, StageEdge::Right] {
        let scene = build_rail_scene_layout(
            &sample_state("floating_islands", edge.as_str()),
            &theme,
            edge,
            3072,
            1728,
            margin,
            14,
            None,
            0.0,
        );
        assert_eq!(scene.meters.len(), 3);
        for m in &scene.meters {
            assert_eq!(m.axis, RailMeterAxis::Horizontal);
            assert_eq!((m.track_rect.width, m.track_rect.height), (28, 2));
        }
    }
}

#[test]
fn telemetry_missing_temp_centers_single_line() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    let mut st = sample_state("floating_islands", "top");
    st.gpu_temp_c = None;
    st.mem_temp_c = None;
    st.mem_used_label = Some("9.6G".to_string());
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
    let gpu_txt = scene
        .texts
        .iter()
        .find(|t| t.text == "18%")
        .expect("gpu pct");
    assert_eq!(gpu_txt.rect.y, margin + 14);
    assert_eq!(gpu_txt.rect.height, 17);

    assert!(scene.texts.iter().any(|t| t.text == "9.6G"));
    let mem_txt = scene
        .texts
        .iter()
        .find(|t| t.text == "45%")
        .expect("mem pct");
    assert_eq!(mem_txt.rect.y, margin + 8);

    st.mem_used_label = None;
    let scene_no_mem = build_rail_scene_layout(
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
    let mem_txt_centered = scene_no_mem
        .texts
        .iter()
        .find(|t| t.text == "45%")
        .expect("mem pct centered");
    assert_eq!(mem_txt_centered.rect.y, margin + 14);
}

#[test]
fn telemetry_severity_color_policy() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let pal = TelemPalette::from_theme(&theme);
    let margin = rail_edge_margin_px(&theme);
    let mut st = sample_state("floating_islands", "top");
    st.cpu_temp_c = Some(93);
    st.gpu_pct = 99;
    st.gpu_temp_c = Some(50);
    st.mem_pct = 94;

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
    let cpu_box = scene
        .hit_boxes
        .iter()
        .find(|b| b.target == RailHitTarget::TelemetryCpu)
        .expect("cpu hitbox");
    assert!(
        scene
            .fills
            .iter()
            .any(|f| f.rect == cpu_box.rect && f.rgba == pal.telem_hot_chip_f),
        "expected hot danger backdrop on CPU cell"
    );
    assert_eq!(scene.meters[0].fill_rgba, pal.err_f);
    assert_eq!(scene.meters[1].fill_rgba, pal.accent_f);
    let gpu_txt = scene
        .texts
        .iter()
        .find(|t| t.text == "99%")
        .expect("gpu 99%");
    assert_eq!(gpu_txt.color_rgba, pal.ink_u8);
    let mem_txt = scene
        .texts
        .iter()
        .find(|t| t.text == "94%")
        .expect("mem 94%");
    assert_eq!(mem_txt.color_rgba, pal.err_u8);
}

#[test]
fn telemetry_island_visible_on_1280_and_1366() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    let mut st = sample_state("floating_islands", "top");
    st.media_present = true;
    st.media_label = Some("Song".to_string());
    st.tray_items = (0..8)
        .map(|i| StageRailTrayItem {
            item_id: format!(":1.{i}/StatusNotifierItem"),
            label: format!("T{i}"),
            has_menu: true,
            icon_hash: 0xAA01 + i as u64,
        })
        .collect();
    st.tray_total_count = 8;

    for w in [1280, 1366] {
        let scene =
            build_rail_scene_layout(&st, &theme, StageEdge::Top, w, 800, margin, 14, None, 0.0);
        assert!(
            scene.geometry.pills.iter().any(|p| p.id == "telemetry"),
            "telemetry island hidden at width {w}"
        );
        for pair in scene.geometry.pills.windows(2) {
            let a = pair[0].rect;
            let b = pair[1].rect;
            assert!(a.x + a.width < b.x, "pill overlap at width {w}");
        }
        let center_pill = scene
            .geometry
            .pills
            .iter()
            .find(|p| p.id == "center")
            .expect("center pill");
        assert!(center_pill.rect.width >= 56);
    }
}

#[test]
fn telemetry_compact_drops_gauges_when_room_tight() {
    assert_eq!(telem_core_span(false, true), 232);
    assert_eq!(telem_core_span(false, false), 250);
    assert_eq!(telem_core_span(true, false), 208);
    assert_eq!(telem_core_span(true, true), 208);
    assert!(choose_compact(496, 497));
    assert!(!choose_compact(497, 497));

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let margin = rail_edge_margin_px(&theme);
    let mut st = sample_state("floating_islands", "top");
    // 4 apps + 8 tray items puts 1280px `telem_room` cleanly between compact (479) and full (497).
    st.apps = (0..4)
        .map(|i| StageRailApp {
            window_id: 100 + i,
            app_id: format!("App{i}"),
            title: format!("App{i}"),
            label: format!("A{i}"),
            focused: i == 0,
            window_count: 1,
            icon_hash: Some(0x2000 + i),
        })
        .collect();
    st.tray_items = (0..8)
        .map(|i| StageRailTrayItem {
            item_id: format!(":1.{i}/StatusNotifierItem"),
            label: format!("T{i}"),
            has_menu: true,
            icon_hash: 0xAA01 + i as u64,
        })
        .collect();
    st.tray_total_count = 8;

    let scene = build_rail_scene_layout(
        &st,
        &theme,
        StageEdge::Top,
        1280,
        800,
        margin,
        14,
        None,
        0.0,
    );
    assert!(scene.geometry.pills.iter().any(|p| p.id == "telemetry"));
    assert!(
        scene.meters.is_empty(),
        "compact mode should drop telemetry level gauges when room is tight"
    );
}

#[test]
fn telemetry_net_activity_and_offline_state() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let pal = TelemPalette::from_theme(&theme);
    let margin = rail_edge_margin_px(&theme);
    let mut st = sample_state("floating_islands", "top");
    st.net_rx_active = true;
    st.net_tx_active = false;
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
    let down = scene
        .texts
        .iter()
        .find(|t| t.text == "↓")
        .expect("down arrow");
    let up = scene
        .texts
        .iter()
        .find(|t| t.text == "↑")
        .expect("up arrow");
    assert_eq!(down.color_rgba, pal.accent_u8);
    assert_eq!(up.color_rgba, pal.muted_u8);

    st.net_connected = false;
    st.locale = "zh_CN".to_string();
    let off_scene = build_rail_scene_layout(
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
    assert!(off_scene.texts.iter().any(|t| t.text == "离线"));
    assert!(!off_scene.texts.iter().any(|t| t.text == "↓"));
}
