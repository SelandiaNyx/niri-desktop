//! Unit tests for the Stage optical rail 5-island layout.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::stage::{
    StageRailApp, StageRailState, StageRailTrayItem, StageRailUiIcon, StageRailWorkspace,
};

use super::super::telemetry_cells::{TelemPalette, choose_compact, telem_core_span};
use super::*;
use crate::cli::StageEdge;

    fn sample_state(style: &str, edge: &str) -> StageRailState {
        StageRailState {
            rail_visible: true,
            rail_style: style.to_string(),
            dock_edge: edge.to_string(),
            locale: "zh_CN".to_string(),
            workspaces: vec![
                StageRailWorkspace {
                    id: 1,
                    idx: 1,
                    name: None,
                    active: true,
                    occupied: true,
                    column_count: 3,
                },
                StageRailWorkspace {
                    id: 2,
                    idx: 2,
                    name: None,
                    active: false,
                    occupied: true,
                    column_count: 1,
                },
                StageRailWorkspace {
                    id: 3,
                    idx: 3,
                    name: None,
                    active: false,
                    occupied: false,
                    column_count: 0,
                },
            ],
            apps: vec![StageRailApp {
                window_id: 77,
                app_id: "Alacritty".to_string(),
                title: "fish".to_string(),
                label: "AL".to_string(),
                focused: true,
                window_count: 2,
                icon_hash: Some(0x1111_2222),
            }],
            clock_primary: "12:34".to_string(),
            clock_secondary: Some("周日".to_string()),
            show_telemetry: true,
            cpu_pct: 32,
            cpu_temp_c: Some(54),
            gpu_pct: 18,
            gpu_temp_c: Some(46),
            mem_pct: 45,
            mem_temp_c: Some(38),
            net_pct: 12,
            net_label: Some("1.2M".to_string()),
            net_rx_label: Some("1.2M".to_string()),
            net_tx_label: Some("240K".to_string()),
            tray_items: vec![
                StageRailTrayItem {
                    item_id: ":1.10/StatusNotifierItem".to_string(),
                    label: "Fcitx5".to_string(),
                    has_menu: true,
                    icon_hash: 0xAA01,
                },
                StageRailTrayItem {
                    item_id: ":1.11/StatusNotifierItem".to_string(),
                    label: "Steam".to_string(),
                    has_menu: true,
                    icon_hash: 0xAA02,
                },
            ],
            tray_total_count: 2,
            volume_pct: 75,
            wireless_battery_pct: Some(88),
            unread_notifications: 3,
            ui_icons: vec![
                StageRailUiIcon {
                    slot: "brand".to_string(),
                    icon_hash: 0xB001,
                },
                StageRailUiIcon {
                    slot: "vol".to_string(),
                    icon_hash: 0xB002,
                },
                StageRailUiIcon {
                    slot: "net".to_string(),
                    icon_hash: 0xB003,
                },
                StageRailUiIcon {
                    slot: "bt".to_string(),
                    icon_hash: 0xB004,
                },
                StageRailUiIcon {
                    slot: "batt".to_string(),
                    icon_hash: 0xB005,
                },
                StageRailUiIcon {
                    slot: "perf".to_string(),
                    icon_hash: 0xB006,
                },
                StageRailUiIcon {
                    slot: "notif".to_string(),
                    icon_hash: 0xB007,
                },
                StageRailUiIcon {
                    slot: "ai".to_string(),
                    icon_hash: 0xB008,
                },
                StageRailUiIcon {
                    slot: "deck".to_string(),
                    icon_hash: 0xB009,
                },
                StageRailUiIcon {
                    slot: "telem_cpu".to_string(),
                    icon_hash: 0xB00A,
                },
                StageRailUiIcon {
                    slot: "telem_gpu".to_string(),
                    icon_hash: 0xB00B,
                },
                StageRailUiIcon {
                    slot: "telem_mem".to_string(),
                    icon_hash: 0xB00C,
                },
            ],
            ..StageRailState::default()
        }
    }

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
        use niridesk_ipc::stage::StageRailCapsule;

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
        use niridesk_ipc::stage::StageRailCapsule;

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
