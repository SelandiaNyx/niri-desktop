//! Focused unit tests for `solver` submodules: target sorting, JSON ingestion,
//! scrolling-strip reconstruction, and magnetic edge/drag snapping.

use niridesk_wayland::{OutputInfo, OutputTransform};

use super::super::types::{NiriWindowLayoutRaw, NiriWindowRaw, RectF, SnapTarget, SnapTargetKind};
use super::json_ingest::{make_window_target, resolve_window_size};
use super::scrolling_strip::reconstruct_scrolling_strip_targets;
use super::SnapSolver;

const BIDI_17: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_controls_65() -> Vec<char> {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .map(|cp| char::from_u32(cp).expect("valid control scalar"))
        .collect()
}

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

#[test]
fn from_targets_driftsort_handles_interleaved_nan_inf_and_finite_areas() {
    // 28 targets (> 20) ensure Rust's driftsort exercises full run/partition consistency checks.
    // `RectF::area()` clamps negative/NaN dimensions to 0.0 via `max(0.0)`, so `Inf * 0.0` and
    // `Inf * NegInf` are included to produce genuine `NaN` areas alongside `+Inf` and finite values.
    let cases: [(&str, f64, f64); 28] = [
        ("nan-inf-zero", f64::INFINITY, 0.0),
        ("f-5000", 100.0, 50.0),
        ("inf-pos-1", f64::INFINITY, 10.0),
        ("f-10", 2.0, 5.0),
        ("neg-inf-w", f64::NEG_INFINITY, 10.0),
        ("f-3000", 60.0, 50.0),
        ("nan-zero-inf", 0.0, f64::INFINITY),
        ("f-100", 10.0, 10.0),
        ("overflow-inf", f64::MAX, 2.0),
        ("f-900", 30.0, 30.0),
        ("nan-w-clamped", f64::NAN, 100.0),
        ("f-1", 1.0, 1.0),
        ("nan-inf-neginf", f64::INFINITY, f64::NEG_INFINITY),
        ("f-2000", 40.0, 50.0),
        ("inf-pos-2", 10.0, f64::INFINITY),
        ("f-50", 5.0, 10.0),
        ("neg-inf-h", 10.0, f64::NEG_INFINITY),
        ("f-4000", 80.0, 50.0),
        ("nan-h-clamped", 100.0, f64::NAN),
        ("f-250", 25.0, 10.0),
        ("neg-w-clamped", -5.0, 10.0),
        ("f-750", 25.0, 30.0),
        ("nan-inf-zero-2", f64::INFINITY, 0.0),
        ("f-6000", 120.0, 50.0),
        ("zero", 0.0, 0.0),
        ("f-5", 1.0, 5.0),
        ("inf-pos-3", f64::MAX, f64::MAX),
        ("f-1500", 30.0, 50.0),
    ];

    let targets: Vec<SnapTarget> = cases
        .iter()
        .map(|&(id, w, h)| {
            make_target(
                id,
                SnapTargetKind::TiledWindow,
                RectF::new(0.0, 0.0, w, h),
                false,
            )
        })
        .collect();

    assert!(targets.len() >= 24);
    assert!(targets.iter().any(|t| t.rect.area().is_nan()));
    assert!(targets.iter().any(|t| t.rect.area() == f64::INFINITY));
    assert!(targets.iter().any(|t| t.rect.width == f64::NEG_INFINITY));
    assert!(targets.iter().any(|t| t.rect.area() > 0.0 && t.rect.area().is_finite()));

    let solver = SnapSolver::from_targets(targets);
    let ids: Vec<&str> = solver.targets.iter().map(|t| t.id.as_str()).collect();
    let expected: [&str; 28] = [
        // Zero/clamped finite areas preserve input order under stable sort.
        "neg-inf-w",
        "nan-w-clamped",
        "neg-inf-h",
        "nan-h-clamped",
        "neg-w-clamped",
        "zero",
        // Positive finite areas in ascending order.
        "f-1",
        "f-5",
        "f-10",
        "f-50",
        "f-100",
        "f-250",
        "f-750",
        "f-900",
        "f-1500",
        "f-2000",
        "f-3000",
        "f-4000",
        "f-5000",
        "f-6000",
        // All non-finite areas (NaN and +Inf) map to +Inf, sort last, and keep input order.
        "nan-inf-zero",
        "inf-pos-1",
        "nan-zero-inf",
        "overflow-inf",
        "nan-inf-neginf",
        "inf-pos-2",
        "nan-inf-zero-2",
        "inf-pos-3",
    ];
    assert_eq!(ids, expected);
    assert!(solver.targets[..20].iter().all(|t| t.rect.area().is_finite()));
    assert!(solver.targets[20..].iter().all(|t| !t.rect.area().is_finite()));
    assert!(solver.targets[..20]
        .windows(2)
        .all(|pair| pair[0].rect.area().total_cmp(&pair[1].rect.area()).is_le()));
}

#[test]
fn make_window_target_characterizes_17_bidi_65_controls_and_18_unicode_ws() {
    let controls = all_controls_65();
    assert_eq!(BIDI_17.len(), 17);
    assert_eq!(controls.len(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);

    let rect = RectF::new(0.0, 0.0, 640.0, 480.0);
    let make_win = |title: Option<String>, app_id: Option<String>| NiriWindowRaw {
        id: 42,
        title,
        app_id,
        workspace_id: Some(1),
        is_focused: false,
        is_floating: false,
        layout: NiriWindowLayoutRaw::default(),
    };

    // All 18 non-control non-ASCII Unicode whitespace chars are trimmed by `str::trim()`,
    // so a title composed solely of Unicode whitespace falls back to `app_id`.
    for &ws in UNICODE_WS_18 {
        let win = make_win(Some(ws.to_string()), Some("kitty".to_string()));
        assert_eq!(
            make_window_target(&win, "DP-1", rect).label,
            "kitty",
            "title of U+{:04X} should fall back to app_id",
            ws as u32
        );
    }

    // NOTE(prod bug): `json_ingest::make_window_target` does NOT strip invisible Bidi/format
    // codepoints or control characters, and only checks `!s.trim().is_empty()` on `title`.
    // As a result, titles containing solely a Bidi/format char (all 17) or non-whitespace
    // control char (59 of 65) bypass the `app_id` / `"Window"` fallback and emit raw poison.
    for &ch in BIDI_17 {
        let raw = ch.to_string();
        let win = make_win(Some(raw.clone()), Some("kitty".to_string()));
        assert_eq!(
            make_window_target(&win, "DP-1", rect).label,
            raw,
            "NOTE: Bidi U+{:04X} currently bypasses fallback",
            ch as u32
        );
    }
    for &ch in &controls {
        let raw = ch.to_string();
        let win = make_win(Some(raw.clone()), Some("kitty".to_string()));
        let expected = if ch.is_whitespace() { "kitty" } else { raw.as_str() };
        assert_eq!(
            make_window_target(&win, "DP-1", rect).label,
            expected,
            "control U+{:04X} label mismatch",
            ch as u32
        );
    }

    // NOTE(prod bug): `make_window_target` does NOT filter blank/whitespace-only `app_id`
    // via `.filter(|s| !s.trim().is_empty())`, so `app_id = Some("   ")` wins over `"Window"`.
    let blank_app = make_win(Some("   ".to_string()), Some("\u{3000} ".to_string()));
    assert_eq!(make_window_target(&blank_app, "DP-1", rect).label, "\u{3000} ");
}

#[test]
fn json_ingest_handles_malformed_json_workspace_focus_and_clip_boundaries() {
    let fallback = vec![make_output("DP-1", 0, 0, 1000, 800, 1.0)];

    // Malformed JSON across all three streams degrades cleanly to Wayland fallback outputs.
    let bad = SnapSolver::from_niri_json(Some("{bad"), Some("[bad"), Some("nope"), &fallback);
    assert_eq!(bad.targets.len(), 1);
    assert_eq!(bad.targets[0].id, "output:DP-1");

    // Active workspace filtering + output focus propagation + 8px clip boundary.
    let outputs = r#"{
        "DP-1": { "name": "DP-1", "logical": { "x": 0, "y": 0, "width": 1000, "height": 800, "scale": 1.0 } },
        "DP-2": { "name": "DP-2", "logical": { "x": 1000, "y": 0, "width": 1000, "height": 800, "scale": 1.0 } }
    }"#;
    let workspaces = r#"[
        { "id": 10, "output": "DP-1", "is_active": true, "is_focused": false },
        { "id": 20, "output": "DP-2", "is_active": true, "is_focused": true },
        { "id": 30, "output": "DP-1", "is_active": false, "is_focused": false }
    ]"#;
    let windows = r#"[
        {
            "id": 1, "title": "OnInactive", "app_id": "a", "workspace_id": 30,
            "is_focused": false, "is_floating": false,
            "layout": { "tile_size": [200.0, 200.0], "window_size": [200, 200], "tile_pos_in_workspace_view": [10.0, 10.0] }
        },
        {
            "id": 2, "title": "ClipKeep8", "app_id": "b", "workspace_id": 10,
            "is_focused": false, "is_floating": false,
            "layout": { "tile_size": [100.0, 100.0], "window_size": [100, 100], "tile_pos_in_workspace_view": [992.0, 10.0] }
        },
        {
            "id": 3, "title": "ClipDrop7", "app_id": "c", "workspace_id": 10,
            "is_focused": false, "is_floating": false,
            "layout": { "tile_size": [100.0, 100.0], "window_size": [100, 100], "tile_pos_in_workspace_view": [993.0, 10.0] }
        }
    ]"#;
    let solver = SnapSolver::from_niri_json(Some(outputs), Some(workspaces), Some(windows), &[]);
    let dp1 = solver.targets.iter().find(|t| t.id == "output:DP-1").unwrap();
    let dp2 = solver.targets.iter().find(|t| t.id == "output:DP-2").unwrap();
    assert!(!dp1.is_focused && dp2.is_focused);
    assert!(!solver.targets.iter().any(|t| t.id == "window:1"));
    assert_eq!(
        solver.targets.iter().find(|t| t.id == "window:2").unwrap().rect,
        RectF::new(992.0, 10.0, 8.0, 100.0)
    );
    assert!(!solver.targets.iter().any(|t| t.id == "window:3"));
}

#[test]
fn scrolling_strip_and_magnetism_cover_fullscreen_disabled_and_non_finite_edges() {
    let out_rect = RectF::new(0.0, 0.0, 1000.0, 800.0);
    let full_w = NiriWindowRaw {
        id: 11,
        title: Some("Full".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: true,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([2, 1]),
            tile_size: [1000.0, 800.0],
            window_size: [1000, 800],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    let shifted_out = NiriWindowRaw {
        id: 12,
        title: Some("Off".to_string()),
        app_id: None,
        workspace_id: Some(1),
        is_focused: false,
        is_floating: false,
        layout: NiriWindowLayoutRaw {
            pos_in_scrolling_layout: Some([5, 1]),
            tile_size: [400.0, 400.0],
            window_size: [400, 400],
            tile_pos_in_workspace_view: None,
            window_offset_in_tile: [0.0, 0.0],
        },
    };
    let strip = reconstruct_scrolling_strip_targets("DP-1", out_rect, &[&shifted_out, &full_w]);
    assert_eq!(strip.len(), 1);
    assert_eq!(strip[0].id, "window:11");
    assert_eq!(strip[0].rect, out_rect);

    let solver = SnapSolver::from_targets(vec![make_target(
        "w1",
        SnapTargetKind::TiledWindow,
        RectF::new(100.0, 200.0, 300.0, 400.0),
        true,
    )]);

    // Exact threshold boundary snaps; beyond threshold does not.
    assert_eq!(solver.snap_point(90.0, 190.0, 10.0).0, 100.0);
    assert_eq!(solver.snap_point(89.99, 189.99, 10.0).0, 89.99);
    // Negative threshold, NaN coordinates, and disabled drag return unsnapped values.
    assert_eq!(solver.snap_point(99.0, 199.0, -5.0).0, 99.0);
    assert!(solver.snap_point(f64::NAN, 200.0, 10.0).0.is_nan());
    assert!(solver.hover_target(f64::NAN, 250.0).is_none());

    let disabled = solver.snap_drag_rect(99.0, 199.0, 401.0, 601.0, 10.0, false);
    assert_eq!(disabled.rect, RectF::new(99.0, 199.0, 302.0, 402.0));
    assert!(disabled.guides.vertical_x.is_empty() && disabled.matched_target_id.is_none());

    // Target match tolerance boundary: 1.5px matches, 1.51px does not.
    let exact = solver.snap_drag_rect(101.5, 200.0, 400.0, 600.0, 0.5, true);
    assert_eq!(exact.matched_target_id.as_deref(), Some("w1"));
    let missed = solver.snap_drag_rect(101.51, 200.0, 400.0, 600.0, 0.5, true);
    assert!(missed.matched_target_id.is_none());
}
