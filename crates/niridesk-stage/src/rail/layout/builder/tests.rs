//! Pure-Rust unit tests for `rail::layout::builder` covering all 4 screen edges, both rail
//! styles, HiDPI-scaled logical dimensions, zero/overflow/non-finite invariants, metric caps,
//! dark/light palette & hover emission, Bidi/control title guards, and squircle scanlines.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_protocol::stage::{
    StageRailApp, StageRailCapsule, StageRailState, StageRailTrayItem, StageRailUiIcon,
    StageRailWorkspace,
};

use super::build::build_rail_scene_layout;
use super::measure::{
    MAX_RAIL_OUTPUT_DIM, MAX_RAIL_PAD, MAX_TEXT_MEASURE_CHARS, estimate_text_span_px,
    measure_rail_metrics, sanitize_ws_slide_offset, truncate_media_title,
};
use crate::cli::StageEdge;
use crate::layout::{IntRect, StagePillSpec, StageSurfaceGeometry, compute_rail_layout};
use crate::rail::layout::types::RailHitTarget;
use crate::sanitize::is_bidi_or_invisible_format;

type RailStyle = &'static str;
type LogicalOutput = (i32, i32);
type PillIdSeq<'a> = &'a [&'static str];

const RAIL_STYLES: [RailStyle; 2] = ["floating_islands", "unified_spine"];

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn dark_theme() -> niridesk_design::ResolvedTheme {
    default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
}

fn light_theme() -> niridesk_design::ResolvedTheme {
    default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false)
}

fn populated_state(style: RailStyle, edge: StageEdge) -> StageRailState {
    let workspaces = (1_u8..=12)
        .map(|i| StageRailWorkspace {
            id: u64::from(i),
            idx: i,
            name: (i % 3 == 0).then(|| format!("WS{i}")),
            active: i == 2,
            occupied: i <= 6,
            column_count: if i == 2 { 3 } else { u8::from(i <= 6) },
        })
        .collect();
    let apps = (1_u64..=10)
        .map(|id| StageRailApp {
            window_id: id,
            app_id: format!("app-{id}"),
            title: format!("Window {id}"),
            label: format!("A{id}"),
            focused: id == 1,
            window_count: 1,
            icon_hash: Some(0x1000 + id),
        })
        .collect();
    let tray_items = (0_usize..10)
        .map(|i| StageRailTrayItem {
            item_id: format!("tray-{i}"),
            label: format!("Tray {i}"),
            has_menu: true,
            icon_hash: 0x2000 + i as u64,
        })
        .collect();
    let custom_capsules = (0_usize..6)
        .map(|i| StageRailCapsule {
            id: format!("cap-{i}"),
            text: format!("Cap{i}"),
            active: i == 0,
            warn: i == 1,
        })
        .collect();
    let ui_icons = [
        "brand", "vol", "net", "bt", "batt", "perf", "notif", "ai", "deck",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, slot)| StageRailUiIcon {
        slot: slot.to_string(),
        icon_hash: 0x3000 + i as u64,
    })
    .collect();

    StageRailState {
        rail_style: style.to_string(),
        dock_edge: format!("{edge:?}").to_ascii_lowercase(),
        workspaces,
        apps,
        clock_primary: "12:34".to_string(),
        clock_secondary: Some("Fri".to_string()),
        recording_active: true,
        focus_timer_label: Some("25:00".to_string()),
        media_present: true,
        media_playing: true,
        media_label: Some("Song Title Long Enough".to_string()),
        media_progress_permille: Some(500),
        show_telemetry: true,
        cpu_pct: 42,
        gpu_pct: 17,
        mem_pct: 63,
        net_pct: 25,
        tray_items,
        tray_total_count: 10,
        mic_muted: true,
        idle_inhibited: true,
        wireless_battery_pct: Some(77),
        unread_notifications: 4,
        active_cast_count: 2,
        ui_icons,
        custom_capsules,
        ..StageRailState::default()
    }
}

fn empty_state(style: RailStyle) -> StageRailState {
    StageRailState {
        rail_style: style.to_string(),
        workspaces: Vec::new(),
        apps: Vec::new(),
        clock_primary: String::new(),
        clock_secondary: None,
        show_workspaces: false,
        show_running_apps: false,
        show_media_capsule: false,
        show_activity_dots: false,
        show_telemetry: false,
        show_tray: false,
        show_wireless_battery: false,
        show_perf_button: false,
        show_ai_button: false,
        end_controls_order: Vec::new(),
        ..StageRailState::default()
    }
}

fn assert_finite_draw_lists(layout: &crate::rail::layout::types::RailSceneLayout) {
    for pill in &layout.geometry.pills {
        assert!(!pill.rect.is_empty(), "empty pill {}", pill.id);
        assert!(pill.radius_px.is_finite() && pill.radius_px >= 0.0);
    }
    for fill in &layout.fills {
        assert!(!fill.rect.is_empty(), "empty fill rect");
        assert!(fill.radius_px.is_finite() && fill.radius_px >= 0.0);
        assert!(fill.rgba.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
    }
    for meter in &layout.meters {
        assert!(!meter.track_rect.is_empty(), "empty meter rect");
        assert!(meter.fill_fraction.is_finite() && (0.0..=1.0).contains(&meter.fill_fraction));
        assert!(meter.fill_rgba.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
        assert!(meter.track_rgba.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
    }
    for icon in &layout.icons {
        assert!(!icon.rect.is_empty(), "empty icon rect");
    }
    for hit in &layout.hit_boxes {
        assert!(!hit.rect.is_empty(), "empty hit_box {:?}", hit.target);
    }
}

#[test]
fn compile_time_constants_and_slide_offset_sanitizer_guards() {
    const { assert!(MAX_RAIL_OUTPUT_DIM == 16_384) };
    const { assert!(MAX_RAIL_PAD == 64) };
    const { assert!(MAX_TEXT_MEASURE_CHARS == 64) };
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(StageEdge::ALL.len() == 4) };

    assert_eq!(sanitize_ws_slide_offset(0.0), 0.0);
    assert_eq!(sanitize_ws_slide_offset(-0.0), 0.0);
    assert_eq!(sanitize_ws_slide_offset(123.5), 123.5);
    assert_eq!(sanitize_ws_slide_offset(-512.0), -512.0);
    assert_eq!(sanitize_ws_slide_offset(512.0), 512.0);
    assert_eq!(sanitize_ws_slide_offset(-999.0), -512.0);
    assert_eq!(sanitize_ws_slide_offset(999.0), 512.0);
    assert_eq!(sanitize_ws_slide_offset(f32::MAX), 512.0);
    assert_eq!(sanitize_ws_slide_offset(f32::MIN), -512.0);
    assert_eq!(sanitize_ws_slide_offset(f32::NAN), 0.0);
    assert_eq!(sanitize_ws_slide_offset(f32::INFINITY), 0.0);
    assert_eq!(sanitize_ws_slide_offset(f32::NEG_INFINITY), 0.0);
}

#[test]
fn estimate_text_span_px_caps_chars_strips_bidi_controls_and_saturates() {
    assert_eq!(estimate_text_span_px("", 8, 12), 0);
    assert_eq!(estimate_text_span_px("abc", 7, 12), 21);
    assert_eq!(estimate_text_span_px("中文🎵", 7, 12), 36);
    assert_eq!(estimate_text_span_px("a中", 7, 12), 19);

    let mut invisible_only = String::new();
    invisible_only.extend(CANONICAL_17_BIDI);
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        invisible_only.push(char::from_u32(code).expect("valid control scalar"));
    }
    assert!(CANONICAL_17_BIDI.into_iter().all(is_bidi_or_invisible_format));
    assert_eq!(estimate_text_span_px(&invisible_only, 8, 12), 0);

    let mixed = format!("{invisible_only}A中");
    assert_eq!(estimate_text_span_px(&mixed, 8, 12), 20);

    // Output is bounded to MAX_TEXT_MEASURE_CHARS visible scalars.
    let huge_ascii = "X".repeat(MAX_TEXT_MEASURE_CHARS * 4);
    assert_eq!(
        estimate_text_span_px(&huge_ascii, 7, 12),
        (MAX_TEXT_MEASURE_CHARS as i32) * 7
    );
    // Overflow saturates instead of wrapping negative or panicking.
    assert_eq!(estimate_text_span_px("AB", i32::MAX, i32::MAX), i32::MAX);
    assert_eq!(estimate_text_span_px("中", 1, i32::MAX), i32::MAX);
}

#[test]
fn truncate_media_title_strips_all_17_bidi_controls_and_truncates_by_scalar() {
    assert_eq!(truncate_media_title("", 12), None);
    assert_eq!(truncate_media_title(" \u{00A0}\u{2003}\u{3000}\u{0085} ", 12), None);

    let bidi_only: String = CANONICAL_17_BIDI.into_iter().collect();
    assert_eq!(truncate_media_title(&bidi_only, 12), None);

    for ch in CANONICAL_17_BIDI {
        let input = format!("A{ch}B");
        assert_eq!(truncate_media_title(&input, 12), Some("AB".to_string()));
    }
    assert_eq!(
        truncate_media_title(" \u{202E}\u{0000}\u{061C} ", 12),
        None
    );
    assert_eq!(
        truncate_media_title("Track\u{202E} One", 12),
        Some("Track One".to_string())
    );
    // Whitespace (including CR/LF/TAB/VT/FF/NEL) collapses to a single ASCII space before
    // stripping remaining controls and Bidi chars so tokens never fuse together.
    assert_eq!(
        truncate_media_title("Track\n\r\tOne", 12),
        Some("Track One".to_string())
    );
    assert_eq!(
        truncate_media_title("Track\u{000B}\u{000C}\u{0085}One", 12),
        Some("Track One".to_string())
    );
    assert_eq!(
        truncate_media_title("  Track \u{200B}  One  ", 12),
        Some("Track One".to_string())
    );
    assert_eq!(
        truncate_media_title("A\u{0000}B", 12),
        Some("AB".to_string())
    );
    // Exact fit produces no ellipsis; overflowing reserves 1 scalar for '…'; cap 0 returns None.
    assert_eq!(
        truncate_media_title("ABCDEFGHIJKL", 12),
        Some("ABCDEFGHIJKL".to_string())
    );
    let trunc_ascii = truncate_media_title("ABCDEFGHIJKLMNO", 12);
    assert_eq!(trunc_ascii, Some("ABCDEFGHIJK…".to_string()));
    assert_eq!(trunc_ascii.as_deref().map(|s| s.chars().count()), Some(12));
    assert_eq!(truncate_media_title("你好世界测试", 4), Some("你好世…".to_string()));
    assert_eq!(truncate_media_title("🎵🔥✨🚀", 2), Some("🎵…".to_string()));
    assert_eq!(truncate_media_title("Track One Two", 7), Some("Track…".to_string()));
    assert_eq!(truncate_media_title("a", 1), Some("a".to_string()));
    assert_eq!(truncate_media_title("ab", 1), Some("…".to_string()));
    assert_eq!(truncate_media_title("a\u{200B}b", 1), Some("…".to_string()));
    assert_eq!(truncate_media_title("abc", 0), None);
    assert_eq!(truncate_media_title("   ", 0), None);
}

#[test]
fn builder_handles_extreme_dimensions_nan_slide_and_huge_strings_all_edges() {
    let theme = dark_theme();
    let huge = "A".repeat(10_000);
    let mut state = StageRailState {
        clock_primary: huge.clone(),
        clock_secondary: Some(huge.clone()),
        show_media_capsule: true,
        media_present: true,
        media_label: Some(huge.clone()),
        custom_capsules: vec![StageRailCapsule {
            id: "c1".into(),
            text: huge,
            active: true,
            warn: false,
        }],
        ..StageRailState::default()
    };
    state.show_workspaces = true;

    for edge in StageEdge::ALL {
        for slide in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let max_scene = build_rail_scene_layout(
                &state, &theme, edge, i32::MAX, i32::MAX, i32::MAX, i32::MAX, None, slide,
            );
            assert_eq!(max_scene.geometry.margin_px, MAX_RAIL_PAD);
            assert_eq!(max_scene.geometry.shadow_pad_px, MAX_RAIL_PAD);
            if edge.is_vertical() {
                assert_eq!(max_scene.geometry.surface_height, MAX_RAIL_OUTPUT_DIM);
            } else {
                assert_eq!(max_scene.geometry.surface_width, MAX_RAIL_OUTPUT_DIM);
            }
            assert_eq!(
                max_scene.geometry.exclusive_zone,
                max_scene.geometry.rail_width_px + MAX_RAIL_PAD
            );
            assert_finite_draw_lists(&max_scene);

            let min_scene = build_rail_scene_layout(
                &state, &theme, edge, i32::MIN, i32::MIN, i32::MIN, i32::MIN, None, slide,
            );
            assert_eq!(min_scene.geometry.margin_px, 0);
            assert_eq!(min_scene.geometry.shadow_pad_px, 0);
            assert_eq!(min_scene.geometry.exclusive_zone, min_scene.geometry.rail_width_px);
            if edge.is_vertical() {
                assert_eq!(min_scene.geometry.surface_height, 240);
            } else {
                assert_eq!(min_scene.geometry.surface_width, 320);
            }
            assert_finite_draw_lists(&min_scene);
        }
    }
}

#[test]
fn builder_all_edges_styles_and_hidpi_logical_viewports_keep_valid_geometry() {
    let dark = dark_theme();
    let light = light_theme();
    // Logical outputs representing 1x, 1.25x, 1.5x, 2x, 3x HiDPI scaling factors.
    let viewports: [LogicalOutput; 5] = [
        (1280, 720),  // 1080p @ 1.5x / 720p @ 1x
        (1536, 864),  // 1080p @ 1.25x
        (1920, 1080), // 1080p @ 1x / 4K @ 2x
        (1280, 800),  // 2560x1600 @ 2x
        (2560, 1440), // 5K @ 2x / 1440p @ 1x
    ];

    for style in RAIL_STYLES {
        for edge in StageEdge::ALL {
            let state = populated_state(style, edge);
            for (w, h) in viewports {
                for theme in [&dark, &light] {
                    let scene = build_rail_scene_layout(&state, theme, edge, w, h, 8, 12, None, 0.0);
                    let geom = &scene.geometry;
                    assert_eq!(geom.edge, edge);
                    assert_eq!(geom.exclusive_zone, geom.rail_width_px + geom.margin_px);
                    if edge.is_vertical() {
                        assert_eq!(geom.surface_width, geom.rail_width_px + 20);
                        assert_eq!(geom.surface_height, h);
                    } else {
                        assert_eq!(geom.surface_width, w);
                        assert_eq!(geom.surface_height, geom.rail_width_px + 20);
                    }

                    if style == "unified_spine" {
                        let expected: PillIdSeq<'_> = &["spine"];
                        let ids: Vec<&str> = geom.pills.iter().map(|p| p.id).collect();
                        assert_eq!(ids.as_slice(), expected);
                    } else {
                        assert!(geom.pills.len() >= 3 && geom.pills.len() <= 5);
                        for pair in geom.pills.windows(2) {
                            assert!(
                                !pair[0].rect.intersects(pair[1].rect),
                                "overlap {edge:?} {w}x{h}: {:?} vs {:?}",
                                pair[0],
                                pair[1]
                            );
                        }
                    }
                    assert_finite_draw_lists(&scene);
                }
            }
        }
    }
}

#[test]
fn measure_rail_metrics_enforces_caps_toggles_and_narrow_fallback() {
    let theme = dark_theme();
    let full = populated_state("floating_islands", StageEdge::Top);
    let m_h = measure_rail_metrics(&full, &theme, StageEdge::Top, 1920, 1080, 8, 12);
    assert_eq!(m_h.ws_widths.len(), 10, "workspaces capped at 10");
    assert_eq!(m_h.max_apps_budget, 8);
    assert!(m_h.show_apps_island);
    assert!(m_h.show_telem_island);
    assert!(m_h.media_visible);
    assert!(m_h.media_short_title.as_deref().is_some_and(|s| s.ends_with('…')));
    assert!(m_h.cast_visible);
    assert!(m_h.center_has_activity);
    assert!(m_h.has_unread);
    assert_eq!(m_h.notif_span, 44);
    assert_eq!(m_h.batt_span, 52);

    // Vertical hides inline media short title and uses compact notification/battery spans.
    let m_v = measure_rail_metrics(&full, &theme, StageEdge::Left, 1920, 1080, 8, 12);
    assert!(m_v.vertical);
    assert!(m_v.media_short_title.is_none());
    assert_eq!(m_v.notif_span, m_v.ctrl_btn);
    assert_eq!(m_v.batt_span, 34);
    assert!(!m_v.telem_compact);

    // Ultra-narrow viewport drops optional apps island and triggers compact telemetry if shown.
    let m_narrow = measure_rail_metrics(&full, &theme, StageEdge::Top, 640, 480, 8, 12);
    assert!(!m_narrow.show_apps_island);
    assert!(m_narrow.telem_compact || !m_narrow.show_telem_island);

    // Verify measure.rs end_pos clamp: tiny 320x240 viewport + MAX_RAIL_PAD keeps end island inside
    // major_len on all 4 edges with populated workspaces and end controls.
    for edge in StageEdge::ALL {
        let tiny_state = populated_state("floating_islands", edge);
        let m_tiny = measure_rail_metrics(&tiny_state, &theme, edge, 320, 240, MAX_RAIL_PAD, MAX_RAIL_PAD);
        assert!(m_tiny.end_pos >= 0, "negative end_pos on {edge:?}");
        assert!(
            m_tiny.end_pos + m_tiny.end_len <= m_tiny.major_len,
            "end overflow on {edge:?}: {} + {} > {}",
            m_tiny.end_pos,
            m_tiny.end_len,
            m_tiny.major_len
        );
        if edge.is_vertical() {
            assert_eq!(m_tiny.surface_h, 240);
            assert!(m_tiny.end_pos + m_tiny.end_len <= m_tiny.surface_h);
        } else {
            assert_eq!(m_tiny.surface_w, 320);
            assert!(m_tiny.end_pos + m_tiny.end_len <= m_tiny.surface_w);
        }
    }

    // Verify vertical clock_main_span treats Some("") identically to None.
    let mut empty_sec = empty_state("floating_islands");
    empty_sec.clock_secondary = None;
    let m_none = measure_rail_metrics(&empty_sec, &theme, StageEdge::Left, 1920, 1080, 8, 12);
    empty_sec.clock_secondary = Some(String::new());
    let m_some_empty = measure_rail_metrics(&empty_sec, &theme, StageEdge::Left, 1920, 1080, 8, 12);
    assert_eq!(m_none.clock_inline_text, m_some_empty.clock_inline_text);
    assert_eq!(m_some_empty.actual_center_len, m_none.actual_center_len);
    empty_sec.clock_secondary = Some("Fri".to_string());
    let m_some_non_empty =
        measure_rail_metrics(&empty_sec, &theme, StageEdge::Left, 1920, 1080, 8, 12);
    assert!(m_some_non_empty.actual_center_len > m_none.actual_center_len);

    // Unknown end_controls_order slots are ignored cleanly; empty state hides optional islands.
    let mut unknown_slots = empty_state("floating_islands");
    unknown_slots.end_controls_order = vec!["bogus".into(), "batt".into(), "perf".into()];
    let m_empty = measure_rail_metrics(&unknown_slots, &theme, StageEdge::Bottom, 1920, 1080, 8, 12);
    assert!(!m_empty.show_apps_island);
    assert!(!m_empty.show_telem_island);
    assert!(!m_empty.center_has_activity);
    assert!(m_empty.ws_widths.is_empty());
}

#[test]
fn empty_state_hover_and_dark_light_palettes_emit_consistent_scenes() {
    let dark = dark_theme();
    let light = light_theme();
    for style in RAIL_STYLES {
        let state = empty_state(style);
        for edge in StageEdge::ALL {
            let base = build_rail_scene_layout(&state, &dark, edge, 1280, 720, 6, 10, None, 0.0);
            let hover = build_rail_scene_layout(
                &state,
                &dark,
                edge,
                1280,
                720,
                6,
                10,
                Some(&RailHitTarget::Launcher),
                0.0,
            );
            let light_scene =
                build_rail_scene_layout(&state, &light, edge, 1280, 720, 6, 10, None, 0.0);
            assert_eq!(base.geometry, hover.geometry);
            assert!(hover.fills.len() >= base.fills.len());
            assert_eq!(base.geometry, light_scene.geometry);
            assert_ne!(base.texts[0].color_rgba, light_scene.texts[0].color_rgba);
            assert_finite_draw_lists(&base);
            assert_finite_draw_lists(&hover);
            assert_finite_draw_lists(&light_scene);
        }
    }
}

#[test]
fn compute_rail_layout_and_squircle_scanlines_guard_all_edges_and_extremes() {
    for edge in StageEdge::ALL {
        for morph in [-10.0, 0.0, 0.5, 1.0, 10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let geom = compute_rail_layout(edge, 100, 100, 16, 80, 8, morph);
            assert_eq!(geom.pills.len(), 3);
            assert_eq!(geom.exclusive_zone, 96);
            assert!(geom.pills.iter().all(|p| !p.rect.is_empty()));
            for p in [0.0, 2.0, 4.0, 8.0, 99.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let rects = geom.build_squircle_blur_rects(p);
                assert!(!rects.is_empty());
                assert!(rects.iter().all(|r| !r.is_empty()));
            }
        }
    }

    // Zero / negative rail thickness and padding clamp cleanly without overlap.
    let zero_geom = compute_rail_layout(StageEdge::Right, 0, 0, -50, -10, -10, 0.0);
    assert_eq!(zero_geom.rail_width_px, 16);
    assert_eq!(zero_geom.margin_px, 0);
    assert_eq!(zero_geom.shadow_pad_px, 0);
    assert_eq!(zero_geom.exclusive_zone, 16);
    assert_eq!(zero_geom.surface_height, 240);

    let r = IntRect::new(10, 20, 30, 40);
    assert!(r.contains(10.0, 20.0));
    assert!(!r.contains(40.0, 20.0));
    assert!(!r.contains(10.0, 60.0));
    assert!(!r.contains(f64::NAN, 25.0));
    assert!(!r.contains(15.0, f64::INFINITY));
    assert!(IntRect::new(0, 0, 0, 10).is_empty());
    assert!(!r.intersects(IntRect::new(40, 20, 5, 5)));
    assert!(r.intersects(IntRect::new(39, 59, 5, 5)));

    let geom = StageSurfaceGeometry {
        edge: StageEdge::Left,
        surface_width: 80,
        surface_height: 120,
        rail_width_px: 48,
        margin_px: 0,
        shadow_pad_px: 0,
        exclusive_zone: 48,
        pills: vec![
            StagePillSpec { id: "neg", rect: IntRect::new(0, 0, -5, 10), radius_px: 12.0 },
            StagePillSpec { id: "tiny", rect: IntRect::new(0, 0, 1, 10), radius_px: 12.0 },
            StagePillSpec { id: "nan_r", rect: IntRect::new(0, 0, 48, 120), radius_px: f32::NAN },
            StagePillSpec {
                id: "inf_r",
                rect: IntRect::new(0, 0, 48, 120),
                radius_px: f32::INFINITY,
            },
            StagePillSpec { id: "neg_r", rect: IntRect::new(0, 0, 48, 120), radius_px: -10.0 },
            StagePillSpec { id: "valid", rect: IntRect::new(0, 0, 48, 120), radius_px: 18.0 },
        ],
    };
    let rects = geom.build_squircle_blur_rects(f32::NAN);
    assert!(rects.len() >= 7);
    assert_eq!(rects[0], IntRect::new(0, 0, 1, 10));
    assert_eq!(rects[1], IntRect::new(0, 0, 48, 120));
    assert_eq!(rects[2], IntRect::new(0, 0, 48, 120));
    assert_eq!(rects[3], IntRect::new(0, 0, 48, 120));
    assert!(rects.iter().all(|r| !r.is_empty()));
}
