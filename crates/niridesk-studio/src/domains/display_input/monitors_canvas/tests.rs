//! Unit tests for `monitors_canvas` view-model, drag grid snapping, diffs, KDL parsing,
//! selector hint localization, and IPC/scale/error sanitization.
//!
//! Pure-Rust deterministic coverage only: zero GTK display, zero `env::set_var`,
//! zero hardcoded host paths.

use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriLogicalOutput, NiriOutput, NiriOutputMode, OutputIdentityMode};

use super::apply_revert::{
    format_ipc_err, sanitize_error_text, sanitize_output_scale, sanitize_refresh_hz,
};
use super::canvas_draw::snap_drag_coordinate;
use super::model::{
    EditableMonitor, SCALE_PRESETS, TRANSFORM_SLUGS, fallback_preview_output,
    format_selector_hint, is_quarter_turn_transform, monitors_differ,
    parse_display_kdl_vrr_on_demand,
};

type SnapCase = (i32, f64, f64, i32);
type ScaleCase = (f64, f64);
type RefreshCase = (f64, Option<f64>);
type TransformCase<'a> = (&'a str, bool, (u32, u32));
type SelectorHintCase = (
    &'static str,
    &'static str,
    Option<&'static str>,
    OutputIdentityMode,
    bool,
);

const ALL_17_BIDI_INVISIBLE: &str = concat!(
    "\u{061C}",
    "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
    "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
    "\u{2060}",
    "\u{2066}\u{2067}\u{2068}\u{2069}",
    "\u{FEFF}",
);

const UNICODE_WHITESPACES: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1() -> String {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

fn test_hidpi_output() -> NiriOutput {
    NiriOutput {
        name: "DP-1".into(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: Some([600, 340]),
        modes: vec![NiriOutputMode {
            width: 3840,
            height: 2160,
            refresh_rate: 160_000,
            is_preferred: true,
        }],
        current_mode: Some(0),
        is_custom_mode: false,
        vrr_supported: true,
        vrr_enabled: true,
        logical: Some(NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 3072,
            height: 1728,
            scale: 1.25,
            transform: "normal".into(),
        }),
    }
}

#[test]
fn compile_time_invariants_for_presets_and_character_sets() {
    const { assert!(SCALE_PRESETS.len() == 5) };
    const { assert!(SCALE_PRESETS[0] == 1.0 && SCALE_PRESETS[4] == 2.0) };
    const { assert!(SCALE_PRESETS[0] < SCALE_PRESETS[1] && SCALE_PRESETS[1] < SCALE_PRESETS[2]) };
    const { assert!(SCALE_PRESETS[2] < SCALE_PRESETS[3] && SCALE_PRESETS[3] < SCALE_PRESETS[4]) };
    const { assert!(TRANSFORM_SLUGS.len() == 4) };
    const { assert!(UNICODE_WHITESPACES.len() == 18) };
    assert_eq!(ALL_17_BIDI_INVISIBLE.chars().count(), 17);
    assert_eq!(all_65_c0_del_c1().chars().count(), 65);
    assert!(
        UNICODE_WHITESPACES
            .iter()
            .all(|c| c.is_whitespace() && !c.is_ascii())
    );
}

#[test]
fn editable_monitor_respects_vrr_enabled_and_swaps_rotated_logical_dimensions() {
    let fallback = fallback_preview_output();
    assert_eq!(fallback.name, "Display-1");
    assert_eq!(fallback.modes[0].width, 1920);
    assert_eq!(fallback.modes[0].height, 1080);
    assert_eq!(fallback.modes[0].refresh_rate, 60_000);

    let mut out = test_hidpi_output();
    out.vrr_supported = true;
    out.vrr_enabled = false;
    let mut mon = EditableMonitor::from_niri(out);
    assert!(!mon.vrr_enabled);
    assert!(mon.vrr_on_demand);
    assert_eq!(mon.identity_mode, OutputIdentityMode::AutoEdid);

    let cases: [TransformCase<'_>; 10] = [
        ("normal", false, (3072, 1728)),
        ("180", false, (3072, 1728)),
        ("flipped", false, (3072, 1728)),
        ("flipped-180", false, (3072, 1728)),
        ("90", true, (1728, 3072)),
        ("270", true, (1728, 3072)),
        ("flipped-90", true, (1728, 3072)),
        ("flipped-270", true, (1728, 3072)),
        ("  FLIPPED-90\t", true, (1728, 3072)),
        ("  270\n", true, (1728, 3072)),
    ];
    for (transform, expected_quarter, expected_size) in cases {
        assert_eq!(
            is_quarter_turn_transform(transform),
            expected_quarter,
            "transform={transform:?}"
        );
        mon.transform = transform.to_string();
        assert_eq!(
            mon.logical_size(),
            expected_size,
            "transform={transform:?}"
        );
    }
}

#[test]
fn editable_monitor_handles_empty_modes_out_of_bounds_index_and_non_finite_scale() {
    let mut oob = test_hidpi_output();
    oob.current_mode = Some(99);
    oob.logical = None;
    let mon_oob = EditableMonitor::from_niri(oob);
    assert_eq!(mon_oob.selected_mode_idx, 0);
    assert_eq!(mon_oob.scale, 1.0);
    assert_eq!(mon_oob.transform, "normal");
    assert_eq!((mon_oob.pos_x, mon_oob.pos_y), (0, 0));
    assert!(mon_oob.active_mode().is_some());

    let mut no_mode = test_hidpi_output();
    no_mode.modes.clear();
    no_mode.current_mode = Some(5);
    no_mode.logical = None;
    let mut mon_no_mode = EditableMonitor::from_niri(no_mode);
    assert!(mon_no_mode.active_mode().is_none());
    assert_eq!(mon_no_mode.logical_size(), (1920, 1080));
    mon_no_mode.transform = "90".into();
    assert_eq!(mon_no_mode.logical_size(), (1080, 1920));

    // When `active_mode()` is `None` and `raw.logical` is `Some`, quarter-turn swap
    // is applied iff the requested transform parity differs from `raw.logical.transform`.
    let mut no_mode_with_logical = test_hidpi_output();
    no_mode_with_logical.modes.clear();
    let mut mon_fallback_logical = EditableMonitor::from_niri(no_mode_with_logical);
    assert_eq!(mon_fallback_logical.logical_size(), (3072, 1728));
    mon_fallback_logical.transform = "90".into();
    assert_eq!(mon_fallback_logical.logical_size(), (1728, 3072));
    mon_fallback_logical.transform = "flipped-270".into();
    assert_eq!(mon_fallback_logical.logical_size(), (1728, 3072));
    mon_fallback_logical.transform = "180".into();
    assert_eq!(mon_fallback_logical.logical_size(), (3072, 1728));

    let mut pre_rotated = test_hidpi_output();
    pre_rotated.modes.clear();
    if let Some(ref mut l) = pre_rotated.logical {
        l.width = 1728;
        l.height = 3072;
        l.transform = "90".into();
    }
    let mut mon_pre_rotated = EditableMonitor::from_niri(pre_rotated);
    assert_eq!(mon_pre_rotated.logical_size(), (1728, 3072));
    mon_pre_rotated.transform = "270".into();
    assert_eq!(mon_pre_rotated.logical_size(), (1728, 3072));
    mon_pre_rotated.transform = "normal".into();
    assert_eq!(mon_pre_rotated.logical_size(), (3072, 1728));

    let mut dpi_mon = EditableMonitor::from_niri(test_hidpi_output());
    let scale_cases: [(f64, (u32, u32)); 6] = [
        (f64::NAN, (3840, 2160)),
        (f64::INFINITY, (3840, 2160)),
        (f64::NEG_INFINITY, (3840, 2160)),
        (0.0, (7680, 4320)),
        (-2.0, (7680, 4320)),
        (16.0, (960, 540)),
    ];
    for (bad_scale, expected) in scale_cases {
        dpi_mon.scale = bad_scale;
        assert_eq!(dpi_mon.logical_size(), expected, "scale={bad_scale:?}");
        let peers = vec![&dpi_mon.raw];
        let cfg = dpi_mon.to_display_config(&peers);
        assert!(cfg.scale.is_finite() && (0.5..=4.0).contains(&cfg.scale));
    }
}

#[test]
fn snap_drag_coordinate_matrix_covers_non_finite_grid_and_saturation() {
    let cases: [SnapCase; 14] = [
        (0, 10.0, 0.05, 200),
        (120, -5.0, 0.05, 20),
        (0, 1.0, 0.5, 4),
        (0, 0.4, 0.5, 0),
        (3072, 10.0, 0.0, 3072),
        (3072, 10.0, 0.0001, 3072),
        (3072, 10.0, -0.5, 3072),
        (100, f64::NAN, 0.05, 100),
        (100, f64::INFINITY, 0.05, 100),
        (100, f64::NEG_INFINITY, 0.05, 100),
        (100, 10.0, f64::NAN, 100),
        (100, 10.0, f64::INFINITY, 100),
        (0, 1e18, 0.05, (i32::MAX / 4) * 4),
        (0, -1e18, 0.05, (i32::MIN / 4) * 4),
    ];
    for (start, delta, scale, expected) in cases {
        let got = snap_drag_coordinate(start, delta, scale);
        assert_eq!(
            got, expected,
            "start={start} delta={delta:?} scale={scale:?}"
        );
        if delta.is_finite() && scale.is_finite() && scale > 0.0001 {
            assert_eq!(got % 4, 0, "snapped coordinate must align to 4px grid");
        }
    }
}

#[test]
fn monitors_differ_detects_every_field_and_scale_epsilon() {
    let a = EditableMonitor::from_niri(test_hidpi_output());
    let b = a.clone();
    assert!(!monitors_differ(&[], &[]));
    assert!(monitors_differ(std::slice::from_ref(&a), &[]));
    assert!(!monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&b)
    ));

    let mut scale_within_eps = a.clone();
    scale_within_eps.scale = a.scale + 0.004;
    assert!(!monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&scale_within_eps)
    ));

    let mut scale_over_eps = a.clone();
    scale_over_eps.scale = a.scale + 0.006;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&scale_over_eps)
    ));

    // Non-finite scale mutations must be detected symmetrically, while staying reflexive.
    let mut nan_scale = a.clone();
    nan_scale.scale = f64::NAN;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&nan_scale)
    ));
    assert!(monitors_differ(
        std::slice::from_ref(&nan_scale),
        std::slice::from_ref(&a)
    ));
    assert!(!monitors_differ(
        std::slice::from_ref(&nan_scale),
        std::slice::from_ref(&nan_scale)
    ));
    let mut inf_scale = a.clone();
    inf_scale.scale = f64::INFINITY;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&inf_scale)
    ));
    assert!(monitors_differ(
        std::slice::from_ref(&nan_scale),
        std::slice::from_ref(&inf_scale)
    ));
    assert!(!monitors_differ(
        std::slice::from_ref(&inf_scale),
        std::slice::from_ref(&inf_scale)
    ));
    let mut neg_inf_scale = a.clone();
    neg_inf_scale.scale = f64::NEG_INFINITY;
    assert!(monitors_differ(
        std::slice::from_ref(&inf_scale),
        std::slice::from_ref(&neg_inf_scale)
    ));

    let mut mutated_name = a.clone();
    mutated_name.raw.name = "HDMI-A-1".into();
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_name)
    ));

    let mut mutated_mode = a.clone();
    mutated_mode.selected_mode_idx = 1;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_mode)
    ));

    let mut mutated_pos = a.clone();
    mutated_pos.pos_y = -1080;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_pos)
    ));

    let mut mutated_vrr = a.clone();
    mutated_vrr.vrr_enabled = !a.vrr_enabled;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_vrr)
    ));

    let mut mutated_ondemand = a.clone();
    mutated_ondemand.vrr_on_demand = !a.vrr_on_demand;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_ondemand)
    ));

    let mut mutated_transform = a.clone();
    mutated_transform.transform = "270".into();
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_transform)
    ));

    let mut mutated_id = a.clone();
    mutated_id.identity_mode = OutputIdentityMode::Connector;
    assert!(monitors_differ(
        std::slice::from_ref(&a),
        std::slice::from_ref(&mutated_id)
    ));
}

#[test]
fn to_display_config_and_selector_hints_pass_single_language_copy() {
    let cases: [SelectorHintCase; 4] = [
        ("Acme", "Ultra27", Some("SN-12345"), OutputIdentityMode::AutoEdid, false),
        ("Acme", "Ultra27", Some("SN-12345"), OutputIdentityMode::Connector, false),
        ("Acme", "Ultra27", None, OutputIdentityMode::AutoEdid, true),
        ("", "", None, OutputIdentityMode::AutoEdid, false),
    ];

    for (make, model, serial, id_mode, duplicate_peer) in cases {
        let mut mon = EditableMonitor::from_niri(test_hidpi_output());
        mon.raw.make = make.into();
        mon.raw.model = model.into();
        mon.raw.serial = serial.map(str::to_string);
        mon.identity_mode = id_mode;

        let mut peer_clone = mon.raw.clone();
        peer_clone.name = "DP-2".into();
        let peers: Vec<&NiriOutput> = if duplicate_peer {
            vec![&mon.raw, &peer_clone]
        } else {
            vec![&mon.raw]
        };

        let cfg = mon.to_display_config(&peers);
        assert_eq!(cfg.name, "DP-1");
        assert_eq!(cfg.identity_mode, id_mode);
        assert_eq!(cfg.mode.as_deref(), Some("3840x2160@160.000"));

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (selector, hint) = format_selector_hint(loc, &mon, &peers);
            assert_eq!(cfg.match_selector.as_deref(), Some(selector.as_str()));
            assert_eq!(
                niridesk_design::validate_single_language_copy(to_design_locale(loc), hint),
                Ok(()),
                "selector={selector:?} loc={loc:?} hint={hint:?}"
            );
        }
    }
}

#[test]
fn parse_display_kdl_vrr_on_demand_handles_comments_nesting_and_malformed_lines() {
    let kdl = r#"
// Top-level comment referencing output "Ghost" { variable-refresh-rate on-demand=true }
output "DP-1" {
    mode "2560x1440@144"
    variable-refresh-rate on-demand = true // inline comment
}
output "HDMI-A-1" {
    variable-refresh-rate on-demand=false
}
output "eDP-1" { variable-refresh-rate on-demand=true }
output "DP-2" {
    variable-refresh-rate
}
}
output "DP-3" {
    nested {
        scale 1.5
    }
    variable-refresh-rate on-demand=true
}
// Unquoted or malformed declarations must be ignored safely
output DP-4 { variable-refresh-rate on-demand=true }
output "DP-5 { variable-refresh-rate on-demand=true }
"#;
    let parsed = parse_display_kdl_vrr_on_demand(kdl);
    assert_eq!(parsed.get("DP-1"), Some(&true));
    assert_eq!(parsed.get("HDMI-A-1"), Some(&false));
    assert_eq!(parsed.get("eDP-1"), Some(&true));
    assert_eq!(parsed.get("DP-2"), Some(&false));
    assert_eq!(parsed.get("DP-3"), Some(&true));
    assert!(!parsed.contains_key("Ghost"));
    assert!(!parsed.contains_key("DP-4"));
    assert!(!parsed.contains_key("DP-5"));

    // Tab-separated and multi-whitespace `output` declarations must parse cleanly,
    // while glued tokens (`output"DP-8"`, `output_x "DP-9"`) and stray words are rejected.
    let tabbed = "output\t\"DP-6\" { variable-refresh-rate on-demand=true }\n\
output \t \"DP-7\" { variable-refresh-rate on-demand=false }\n\
output\"DP-8\" { variable-refresh-rate on-demand=true }\n\
output_x \"DP-9\" { variable-refresh-rate on-demand=true }\n\
output foo \"DP-10\" { variable-refresh-rate on-demand=true }\n";
    let tabbed_parsed = parse_display_kdl_vrr_on_demand(tabbed);
    assert_eq!(tabbed_parsed.get("DP-6"), Some(&true));
    assert_eq!(tabbed_parsed.get("DP-7"), Some(&false));
    assert!(!tabbed_parsed.contains_key("DP-8"));
    assert!(!tabbed_parsed.contains_key("DP-9"));
    assert!(!tabbed_parsed.contains_key("DP-10"));
    assert!(parse_display_kdl_vrr_on_demand("").is_empty());
}

#[test]
fn sanitize_output_scale_and_refresh_matrix_clamp_non_finite_values() {
    let scale_cases: [ScaleCase; 10] = [
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (f64::NEG_INFINITY, 1.0),
        (-10.0, 0.5),
        (0.0, 0.5),
        (0.49, 0.5),
        (0.5, 0.5),
        (1.25, 1.25),
        (4.0, 4.0),
        (9.0, 4.0),
    ];
    for (raw, expected) in scale_cases {
        let got = sanitize_output_scale(raw);
        assert!(
            (got - expected).abs() < f64::EPSILON,
            "raw={raw:?} got={got:?} expected={expected:?}"
        );
    }

    let refresh_cases: [RefreshCase; 8] = [
        (f64::NAN, None),
        (f64::INFINITY, None),
        (f64::NEG_INFINITY, None),
        (0.0, None),
        (-0.0, None),
        (-60.0, None),
        (23.976, Some(23.976)),
        (240.0, Some(240.0)),
    ];
    for (raw, expected) in refresh_cases {
        assert_eq!(sanitize_refresh_hz(raw), expected, "raw={raw:?}");
    }
}

#[test]
fn sanitize_error_text_strips_17_bidi_65_controls_and_unicode_whitespace() {
    let c0_del_c1 = all_65_c0_del_c1();
    let unicode_ws: String = UNICODE_WHITESPACES.iter().collect();

    assert_eq!(
        sanitize_error_text(&format!("a{ALL_17_BIDI_INVISIBLE}b"), 64),
        "ab"
    );
    assert_eq!(
        format_ipc_err(format!("{ALL_17_BIDI_INVISIBLE}{c0_del_c1}{unicode_ws}")),
        "compositor IPC error"
    );
    assert_eq!(
        sanitize_error_text(
            &format!("  {ALL_17_BIDI_INVISIBLE}err{c0_del_c1}line{unicode_ws}ok  "),
            64
        ),
        "err line ok"
    );
    assert_eq!(
        format_ipc_err("   \u{202E}bad\r\n\toutput\u{3000}state\x07\x1B   "),
        "bad output state"
    );

    assert_eq!(sanitize_error_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_error_text("ab cd", 5), "ab cd");
    assert_eq!(sanitize_error_text("ab", 1), "…");
    assert_eq!(sanitize_error_text("ab", 0), "");
    assert_eq!(sanitize_error_text("你好世界测试", 4), "你好世…");
}
