//! Focused unit tests for `solver` submodules: target sorting, JSON ingestion,
//! scrolling-strip reconstruction, and magnetic edge/drag snapping.

use niridesk_wayland::{OutputInfo, OutputTransform};

use super::super::types::{NiriWindowLayoutRaw, NiriWindowRaw, RectF, SnapTarget, SnapTargetKind};
use super::json_ingest::resolve_window_size;
use super::scrolling_strip::reconstruct_scrolling_strip_targets;
use super::SnapSolver;

fn make_output(name: &str, x: i32, y: i32, w: u32, h: u32, scale: f64) -> OutputInfo {
    OutputInfo {
        global_name: 1,
        name: name.to_string(),
        description: name.to_string(),
        logical_x: x,
        logical_y: y,
        logical_width: w,
        logical_height: h,
        physical_width: (f64::from(w) * scale).round() as u32,
        physical_height: (f64::from(h) * scale).round() as u32,
        scale,
        integer_scale: scale.ceil().max(1.0) as i32,
        transform: OutputTransform::Normal,
    }
}

fn make_target(id: &str, kind: SnapTargetKind, rect: RectF, is_focused: bool) -> SnapTarget {
    SnapTarget {
        id: id.to_string(),
        kind,
        label: id.to_string(),
        app_id: None,
        output_name: Some("OUT-1".to_string()),
        rect,
        is_focused,
    }
}

#[test]
fn from_targets_sorts_by_kind_focus_then_area_and_survives_nan_area() {
    let solver = SnapSolver::from_targets(vec![
        make_target("out", SnapTargetKind::Output, RectF::new(0.0, 0.0, 1920.0, 1080.0), true),
        make_target("tiled-big", SnapTargetKind::TiledWindow, RectF::new(0.0, 0.0, 1000.0, 800.0), false),
        make_target("tiled-small", SnapTargetKind::TiledWindow, RectF::new(0.0, 0.0, 400.0, 400.0), false),
        make_target("tiled-focus", SnapTargetKind::TiledWindow, RectF::new(0.0, 0.0, 900.0, 900.0), true),
        make_target("float-nan", SnapTargetKind::FloatingWindow, RectF::new(10.0, 10.0, f64::NAN, 100.0), false),
        make_target("float-ok", SnapTargetKind::FloatingWindow, RectF::new(10.0, 10.0, 200.0, 200.0), false),
    ]);
    let ids: Vec<&str> = solver.targets.iter().map(|t| t.id.as_str()).collect();
    // Both floats precede tiled; focused tiled precedes unfocused; smaller unfocused tiled precedes larger.
    assert_eq!(ids[2], "tiled-focus");
    assert_eq!(ids[3], "tiled-small");
    assert_eq!(ids[4], "tiled-big");
    assert_eq!(ids[5], "out");
}

#[test]
fn from_wayland_outputs_and_focused_window_fallbacks() {
    let outs = vec![
        make_output("DP-1", 0, 0, 2560, 1440, 1.0),
        make_output("HDMI-A-1", 2560, 0, 1920, 1080, 1.0),
    ];
    let solver = SnapSolver::from_wayland_outputs(&outs);
    assert_eq!(solver.targets.len(), 2);
    assert!(solver.targets[0].is_focused);
    assert_eq!(solver.targets[0].id, "output:DP-1");
    assert!(solver.focused_window().is_none());
    assert!(solver.hover_target(-50.0, -50.0).is_none());

    // Without a focused window, focused_window falls back to the highest-priority non-output target.
    let unfocused = SnapSolver::from_targets(vec![
        make_target("out", SnapTargetKind::Output, RectF::new(0.0, 0.0, 1920.0, 1080.0), true),
        make_target("tiled", SnapTargetKind::TiledWindow, RectF::new(0.0, 0.0, 800.0, 600.0), false),
    ]);
    assert_eq!(unfocused.focused_window().map(|t| t.id.as_str()), Some("tiled"));
}

#[test]
fn json_ingest_supports_array_outputs_map_key_fallback_and_wayland_merge() {
    let array_outputs = r#"[
        { "name": "DP-1", "logical": { "x": 0, "y": 0, "width": 1920, "height": 1080, "scale": 1.0 } }
    ]"#;
    let fallbacks = vec![
        make_output("DP-1", 99, 99, 100, 100, 1.0), // must not override Niri output
        make_output("DP-2", 1920, 0, 1280, 720, 1.0), // merged in
    ];
    let solver = SnapSolver::from_niri_json(Some(array_outputs), None, None, &fallbacks);
    let dp1 = solver.targets.iter().find(|t| t.id == "output:DP-1").unwrap();
    let dp2 = solver.targets.iter().find(|t| t.id == "output:DP-2").unwrap();
    assert_eq!(dp1.rect, RectF::new(0.0, 0.0, 1920.0, 1080.0));
    assert_eq!(dp2.rect, RectF::new(1920.0, 0.0, 1280.0, 720.0));

    // Empty `name` inside map value falls back to JSON object key.
    let map_outputs = r#"{
        "eDP-1": { "name": "", "logical": { "x": 0, "y": 0, "width": 1600, "height": 900, "scale": 0.0 } }
    }"#;
    let map_solver = SnapSolver::from_niri_json(Some(map_outputs), None, None, &[]);
    assert!(map_solver.targets.iter().any(|t| t.id == "output:eDP-1"));
}

#[test]
fn json_ingest_handles_centered_floating_tiny_skip_label_fallbacks_and_active_ws_empty() {
    let outputs = r#"{
        "DP-1": { "name": "DP-1", "logical": { "x": 0, "y": 0, "width": 1000, "height": 800, "scale": 1.0 } }
    }"#;
    let windows = r#"[
        {
            "id": 1, "title": "   ", "app_id": "kitty", "workspace_id": 1,
            "is_focused": true, "is_floating": true,
            "layout": { "tile_size": [1400.0, 400.0], "window_size": [1400, 400], "tile_pos_in_workspace_view": null }
        },
        {
            "id": 2, "title": null, "app_id": null, "workspace_id": null,
            "is_focused": false, "is_floating": false,
            "layout": { "tile_size": [200.0, 100.0], "window_size": [0, 0], "tile_pos_in_workspace_view": [10.0, 20.0] }
        },
        {
            "id": 3, "title": "Tiny", "app_id": "x", "workspace_id": 1,
            "is_focused": false, "is_floating": true,
            "layout": { "tile_size": [7.0, 100.0], "window_size": [7, 100], "tile_pos_in_workspace_view": [10.0, 20.0] }
        }
    ]"#;
    let solver = SnapSolver::from_niri_json(Some(outputs), None, Some(windows), &[]);
    // Floating window without coordinates is centered & clamped to output width (1000).
    let w1 = solver.targets.iter().find(|t| t.id == "window:1").unwrap();
    assert_eq!(w1.label, "kitty");
    assert_eq!(w1.rect, RectF::new(0.0, 200.0, 1000.0, 400.0));
    // Window without title or app_id falls back to "Window" and uses tile_size when window_size is 0.
    let w2 = solver.targets.iter().find(|t| t.id == "window:2").unwrap();
    assert_eq!(w2.label, "Window");
    assert_eq!(w2.rect, RectF::new(10.0, 20.0, 200.0, 100.0));
    // Sub-8px window is discarded.
    assert!(!solver.targets.iter().any(|t| t.id == "window:3"));
}

#[test]
fn resolve_window_size_clamps_negative_values_to_zero() {
    let layout = NiriWindowLayoutRaw {
        tile_size: [-25.0, 120.0],
        window_size: [0, -10],
        ..Default::default()
    };
    assert_eq!(resolve_window_size(&layout), (0.0, 120.0));
}

#[test]
fn scrolling_strip_stacks_rows_scrolls_focused_column_and_drops_tiny_tiles() {
    let out_rect = RectF::new(0.0, 0.0, 1000.0, 800.0);
    let win_a = NiriWindowRaw {
        id: 1,
        title: Some("Col1 Row1".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: false,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([1, 1]),
            tile_size: [600.0, 300.0],
            window_size: [600, 300],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    let win_b = NiriWindowRaw {
        id: 2,
        title: Some("Col1 Row2".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: false,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([1, 2]),
            tile_size: [600.0, 300.0],
            window_size: [600, 300],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    let win_c = NiriWindowRaw {
        id: 3,
        title: Some("Col2 Focused".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: true,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([2, 1]),
            tile_size: [600.0, 700.0],
            window_size: [600, 700],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    let no_pos = NiriWindowRaw {
        id: 4,
        title: Some("NoPos".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: false,
        is_floating: false,
        layout: NiriWindowLayoutRaw::default(),
    };
    assert!(reconstruct_scrolling_strip_targets("DP-1", out_rect, &[&no_pos]).is_empty());

    let targets =
        reconstruct_scrolling_strip_targets("DP-1", out_rect, &[&win_b, &win_a, &win_c, &no_pos]);
    let t1 = targets.iter().find(|t| t.id == "window:1").unwrap();
    let t2 = targets.iter().find(|t| t.id == "window:2").unwrap();
    let t3 = targets.iter().find(|t| t.id == "window:3").unwrap();
    // Row 1 sits above row 2 inside column 1.
    assert!(t1.rect.y < t2.rect.y);
    assert!((t2.rect.y - (t1.rect.bottom() + 12.0)).abs() < 0.01);
    // Focused column 2 scrolls cleanly into the right edge of the 1000px viewport.
    assert!(t3.rect.right() <= out_rect.right() + 0.01);
    assert!((t3.rect.width - 600.0).abs() < 0.01);
    assert!(!targets.iter().any(|t| t.id == "window:4"));

    // Tile clipping below 32x32 is dropped.
    let tiny = NiriWindowRaw {
        id: 5,
        title: Some("TinyTile".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: false,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([1, 1]),
            tile_size: [20.0, 20.0],
            window_size: [20, 20],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    assert!(reconstruct_scrolling_strip_targets("DP-1", out_rect, &[&tiny]).is_empty());
}

#[test]
fn magnetism_handles_point_snap_reverse_drag_and_guide_dedup() {
    let empty = SnapSolver::default();
    assert_eq!(empty.snap_point(5.0, 6.0, 12.0).0, 5.0);
    assert_eq!(empty.snap_point(5.0, 6.0, 12.0).1, 6.0);

    let solver = SnapSolver::from_targets(vec![
        make_target("w1", SnapTargetKind::TiledWindow, RectF::new(100.0, 200.0, 300.0, 400.0), true),
        // Second edge within 0.5px tests guide deduplication.
        make_target("w2", SnapTargetKind::TiledWindow, RectF::new(100.2, 200.2, 300.0, 400.0), false),
    ]);

    // Zero threshold disables snapping.
    let (px, py, guides) = solver.snap_point(102.0, 202.0, 0.0);
    assert_eq!((px, py), (102.0, 202.0));
    assert!(guides.vertical_x.is_empty() && guides.horizontal_y.is_empty());

    // Independent X/Y snapping: X snaps to 100.0 (closer than w2 at 100.2), Y stays raw.
    let (sx, sy, sguides) = solver.snap_point(95.0, 350.0, 10.0);
    assert_eq!((sx, sy), (100.0, 350.0));
    assert_eq!(sguides.vertical_x, vec![100.0]);
    assert!(sguides.horizontal_y.is_empty());

    // Reverse drag from bottom-right near w1 back to top-left near w1 deduplicates & matches w1.
    let drag = solver.snap_drag_rect(395.0, 596.0, 96.0, 196.0, 10.0, true);
    assert_eq!(drag.rect, RectF::new(100.0, 200.0, 300.0, 400.0));
    assert_eq!(drag.matched_target_id.as_deref(), Some("w1"));
    assert_eq!(drag.guides.vertical_x.len(), 2);
    assert_eq!(drag.guides.horizontal_y.len(), 2);

    // Drag whose both endpoints snap to nearly identical x=100.0 / x=100.2 emits one guide line.
    let dup = solver.snap_drag_rect(99.9, 200.0, 100.3, 250.0, 10.0, true);
    assert_eq!(dup.guides.vertical_x.len(), 1);
    assert!(dup.matched_target_id.is_none());
}

#[test]
fn scrolling_strip_handles_zero_negative_and_non_finite_output_rect() {
    let win = NiriWindowRaw {
        id: 1,
        title: Some("A".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: true,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([1, 1]),
            tile_size: [200.0, 200.0],
            window_size: [200, 200],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    let bad_rects = [
        RectF::new(0.0, 0.0, 0.0, 600.0),
        RectF::new(0.0, 0.0, 800.0, -10.0),
        RectF::new(0.0, 0.0, f64::NAN, 600.0),
        RectF::new(f64::INFINITY, 0.0, 800.0, 600.0),
    ];
    for rect in bad_rects {
        assert!(reconstruct_scrolling_strip_targets("DP-1", rect, &[&win]).is_empty());
    }
    let nan_win = NiriWindowRaw {
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([1, 1]),
            tile_size: [f64::NAN, f64::NAN],
            window_size: [200, 200],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
        ..win
    };
    let targets = reconstruct_scrolling_strip_targets(
        "DP-1",
        RectF::new(0.0, 0.0, 800.0, 600.0),
        &[&nan_win],
    );
    assert_eq!(targets.len(), 1);
    assert!(targets[0].rect.y.is_finite());
}
