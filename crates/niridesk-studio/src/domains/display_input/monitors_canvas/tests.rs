//! Unit tests for `monitors_canvas` view-model, drag grid snapping, diffs, and KDL parsing.

use niridesk_sys::{NiriLogicalOutput, NiriOutput, NiriOutputMode, OutputIdentityMode};

use super::canvas_draw::snap_drag_coordinate;
use super::model::{
    EditableMonitor, fallback_preview_output, monitors_differ, parse_display_kdl_vrr_on_demand,
};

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
fn editable_monitor_respects_vrr_enabled_and_swaps_rotated_logical_dimensions() {
    let fallback = fallback_preview_output();
    assert_eq!(fallback.name, "Display-1");
    assert_eq!(fallback.modes[0].width, 1920);
    assert_eq!(fallback.modes[0].height, 1080);

    let mut out = test_hidpi_output();
    out.vrr_supported = true;
    out.vrr_enabled = false;
    let mut mon = EditableMonitor::from_niri(out);
    assert!(!mon.vrr_enabled);
    assert_eq!(mon.logical_size(), (3072, 1728));

    mon.transform = "90".to_string();
    assert_eq!(mon.logical_size(), (1728, 3072));

    mon.transform = "flipped-270".to_string();
    assert_eq!(mon.logical_size(), (1728, 3072));

    mon.transform = "180".to_string();
    assert_eq!(mon.logical_size(), (3072, 1728));
}

#[test]
fn snap_drag_coordinate_monitors_differ_and_to_display_config_work() {
    assert_eq!(snap_drag_coordinate(0, 10.0, 0.05), 200);
    assert_eq!(snap_drag_coordinate(120, -5.0, 0.05), 20);
    assert_eq!(snap_drag_coordinate(3072, 10.0, 0.0), 3072);
    assert_eq!(snap_drag_coordinate(100, f64::NAN, 0.05), 100);

    let a = EditableMonitor::from_niri(test_hidpi_output());
    let mut b = a.clone();
    assert!(!monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&b)));

    b.pos_x = 3072;
    b.scale = 1.5;
    b.transform = "90".into();
    b.vrr_enabled = true;
    b.vrr_on_demand = true;
    assert!(monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&b)));

    let peers = vec![&b.raw];
    let cfg = b.to_display_config(&peers);
    assert_eq!(cfg.name, b.raw.name);
    assert_eq!(cfg.match_selector.as_deref(), Some("DP-1"));
    assert_eq!(cfg.identity_mode, OutputIdentityMode::AutoEdid);
    assert_eq!(cfg.position, Some((3072, b.pos_y)));
    assert!((cfg.scale - 1.5).abs() < 1e-6);
    assert_eq!(cfg.transform, "90");
    assert!(cfg.vrr_enabled && cfg.vrr_on_demand);

    let mut c = EditableMonitor::from_niri(test_hidpi_output());
    c.raw.make = "Acme".into();
    c.raw.model = "Ultra27".into();
    c.raw.serial = Some("SN-12345".into());
    assert!(!monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&c)));
    c.identity_mode = OutputIdentityMode::Connector;
    assert!(monitors_differ(std::slice::from_ref(&a), std::slice::from_ref(&c)));
    let c_peers = vec![&c.raw];
    assert_eq!(c.to_display_config(&c_peers).match_selector.as_deref(), Some("DP-1"));
    c.identity_mode = OutputIdentityMode::AutoEdid;
    assert_eq!(
        c.to_display_config(&c_peers).match_selector.as_deref(),
        Some("Acme Ultra27 SN-12345")
    );
}

#[test]
fn parse_display_kdl_vrr_on_demand_handles_inline_and_spaced_attributes() {
    let kdl = r#"
output "DP-1" {
    mode "2560x1440@144"
    variable-refresh-rate on-demand = true
}
output "HDMI-A-1" {
    variable-refresh-rate on-demand=false
}
output "eDP-1" { variable-refresh-rate on-demand=true }
"#;
    let parsed = parse_display_kdl_vrr_on_demand(kdl);
    assert_eq!(parsed.get("DP-1"), Some(&true));
    assert_eq!(parsed.get("HDMI-A-1"), Some(&false));
    assert_eq!(parsed.get("eDP-1"), Some(&true));
}

#[test]
fn sanitize_output_scale_and_refresh_clamp_non_finite_values() {
    use super::apply_revert::{sanitize_output_scale, sanitize_refresh_hz};

    assert!((sanitize_output_scale(f64::NAN) - 1.0).abs() < f64::EPSILON);
    assert!((sanitize_output_scale(f64::INFINITY) - 1.0).abs() < f64::EPSILON);
    assert!((sanitize_output_scale(f64::NEG_INFINITY) - 1.0).abs() < f64::EPSILON);
    assert!((sanitize_output_scale(0.1) - 0.5).abs() < f64::EPSILON);
    assert!((sanitize_output_scale(9.0) - 4.0).abs() < f64::EPSILON);
    assert!((sanitize_output_scale(1.25) - 1.25).abs() < f64::EPSILON);

    assert_eq!(sanitize_refresh_hz(f64::NAN), None);
    assert_eq!(sanitize_refresh_hz(f64::INFINITY), None);
    assert_eq!(sanitize_refresh_hz(0.0), None);
    assert_eq!(sanitize_refresh_hz(-60.0), None);
    assert_eq!(sanitize_refresh_hz(144.0), Some(144.0));
}

#[test]
fn sanitize_error_text_strips_canonical_17_bidi_and_collapses_controls() {
    use super::apply_revert::{format_ipc_err, sanitize_error_text};

    let all_17 = concat!(
        "\u{061C}",
        "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
        "\u{2060}",
        "\u{2066}\u{2067}\u{2068}\u{2069}",
        "\u{FEFF}",
    );
    assert_eq!(all_17.chars().count(), 17);
    assert_eq!(sanitize_error_text(&format!("a{all_17}b"), 64), "ab");
    assert_eq!(
        format_ipc_err(format!("{all_17}\r\n\x07\x00")),
        "compositor IPC error"
    );
    assert_eq!(
        sanitize_error_text("  \u{202E}err\r\n\tline\u{0085}ok\x07\x1B\u{FEFF}  ", 64),
        "err line ok"
    );
    assert_eq!(sanitize_error_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_error_text("ab", 1), "…");
    assert_eq!(sanitize_error_text("ab", 0), "");
}
