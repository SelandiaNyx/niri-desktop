//! Display view-model, drag snapping, typed readback and bilingual errors.
//! System-side tests own KDL parsing and all compositor protocol fixtures.
//!
//! Pure-Rust deterministic coverage only: zero GTK display, zero `env::set_var`,
//! zero hardcoded host paths.

use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriLogicalOutput, NiriOutput, NiriOutputMode, OutputIdentityMode};

use super::geometry::{projection, snap_drag_coordinate, snap_edges};
use super::model::{
    EditableMonitor, SCALE_PRESETS, TRANSFORM_SLUGS, active_outputs, format_selector_hint,
    is_quarter_turn_transform, monitors_differ,
};
use super::sanitize_error_text;
use niridesk_sys::niri::display::{DisplayError, DisplayTarget, RefreshPolicy};

type SnapCase = (i32, f64, f64, i32);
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
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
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
    const { assert!(TRANSFORM_SLUGS.len() == 8) };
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
        assert_eq!(mon.logical_size(), expected_size, "transform={transform:?}");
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
    assert_eq!(mon_no_mode.logical_size(), (0, 0));
    mon_no_mode.transform = "90".into();
    assert_eq!(mon_no_mode.logical_size(), (0, 0));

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
        assert!(dpi_mon.edit().is_none());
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

    let mut enabled = a.clone();
    enabled.vrr_enabled = true;
    let mut mutated_ondemand = enabled.clone();
    mutated_ondemand.vrr_on_demand = !enabled.vrr_on_demand;
    assert!(monitors_differ(
        std::slice::from_ref(&enabled),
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
fn edit_and_selector_hints_pass_single_language_copy() {
    let cases: [SelectorHintCase; 4] = [
        (
            "Acme",
            "Ultra27",
            Some("SN-12345"),
            OutputIdentityMode::AutoEdid,
            false,
        ),
        (
            "Acme",
            "Ultra27",
            Some("SN-12345"),
            OutputIdentityMode::Connector,
            false,
        ),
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

        let edit = mon.edit().unwrap();
        assert_eq!(edit.observed, mon.raw);
        assert_eq!(edit.target.identity, id_mode);
        assert_eq!(edit.target.mode_index, mon.raw.current_mode.unwrap());
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (selector, hint) = format_selector_hint(loc, &mon, &peers);
            assert_eq!(
                mon.raw.resolve_kdl_selector(&peers, id_mode).selector,
                selector
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(to_design_locale(loc), hint),
                Ok(()),
                "selector={selector:?} loc={loc:?} hint={hint:?}"
            );
        }
    }
}

#[test]
fn preview_messages_are_localized_and_recovery_failures_are_distinct() {
    use DisplayError::*;
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for reason in [
            Unavailable,
            Busy,
            Changed,
            Invalid,
            Unsupported,
            Configuration,
            Conflict,
            Storage,
            NoUndo,
            Rejected,
            Unverified,
            RecoveryIncomplete,
            ExternalLayout,
            GuardLost,
        ] {
            let msg = super::preview::message(loc, Err(reason));
            assert_eq!(
                niridesk_design::validate_single_language_copy(to_design_locale(loc), msg),
                Ok(()),
                "{msg}"
            );
        }
        assert_ne!(
            super::preview::message(loc, Err(RecoveryIncomplete)),
            super::preview::message(loc, Err(Unverified))
        );
    }
}

#[test]
fn policy_does_not_follow_instantaneous_vrr_for_an_unrelated_edit() {
    let raw = test_hidpi_output();
    let mut target = DisplayTarget::observed(&raw).unwrap();
    let mut mon = EditableMonitor::from_niri(raw);
    for policy in [
        RefreshPolicy::Off,
        RefreshPolicy::OnDemand,
        RefreshPolicy::Always,
    ] {
        target.refresh = policy;
        target.identity = OutputIdentityMode::Connector;
        mon.load_policy(&target);
        mon.scale = 1.5;
        let edit = mon.edit().unwrap();
        assert_eq!(edit.target.refresh, policy);
        assert_eq!(edit.target.identity, OutputIdentityMode::Connector);
    }
    mon.transform = "unknown".into();
    assert!(mon.edit().is_none());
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
        sanitize_error_text(
            &format!("{ALL_17_BIDI_INVISIBLE}{c0_del_c1}{unicode_ws}"),
            240
        ),
        ""
    );
    assert_eq!(
        sanitize_error_text(
            &format!("  {ALL_17_BIDI_INVISIBLE}err{c0_del_c1}line{unicode_ws}ok  "),
            64
        ),
        "err line ok"
    );
    assert_eq!(
        sanitize_error_text("   \u{202E}bad\r\n\toutput\u{3000}state\x07\x1B   ", 240),
        "bad output state"
    );

    assert_eq!(sanitize_error_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_error_text("ab cd", 5), "ab cd");
    assert_eq!(sanitize_error_text("ab", 1), "…");
    assert_eq!(sanitize_error_text("ab", 0), "");
    assert_eq!(sanitize_error_text("你好世界测试", 4), "你好世…");
}

#[test]
fn canvas_has_no_fabricated_or_disabled_outputs_and_preserves_custom_modes() {
    assert!(active_outputs(&[]).is_empty());
    for current in [None, Some(usize::MAX)] {
        let mut disabled = test_hidpi_output();
        disabled.current_mode = current;
        assert!(active_outputs(&[disabled]).is_empty());
    }
    let mut real = test_hidpi_output();
    real.is_custom_mode = true;
    real.logical.as_mut().unwrap().transform = "Flipped180".into();
    let active = active_outputs(&[real]);
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].transform, "flipped-180");
    assert!(active[0].edit().unwrap().observed.is_custom_mode);
    for (slug, transform) in TRANSFORM_SLUGS
        .iter()
        .zip(niridesk_sys::niri::display::OutputTransform::ALL)
    {
        assert_eq!(*slug, transform.kdl());
    }
}

#[test]
fn projection_centers_small_displays_and_fits_distant_negative_origins() {
    let mut m = EditableMonitor::from_niri(test_hidpi_output());
    m.raw.modes[0].width = 1200;
    m.raw.modes[0].height = 720;
    let (s, x, y) = projection(&[m.clone()], 600.0, 180.0);
    assert!((x + s * 480.0 - 300.0).abs() < 1e-6);
    assert!((y + s * 288.0 - 90.0).abs() < 1e-6);
    let mut peer = m.clone();
    m.pos_x = i32::MIN + 100;
    peer.pos_x = i32::MAX - 1024;
    let (s, x, _) = projection(&[m.clone(), peer.clone()], 600.0, 180.0);
    assert!(s > 0.0);
    assert!(x + f64::from(m.pos_x) * s >= 39.99);
    assert!(x + f64::from(peer.pos_x + 960) * s <= 560.01);
}

#[test]
fn fractional_layout_can_snap_to_an_exact_non_grid_edge() {
    let mut primary = EditableMonitor::from_niri(test_hidpi_output());
    primary.raw.modes[0].width = 1366;
    primary.scale = 1.0;
    let pair = [primary.clone(), primary];
    assert_eq!(snap_edges(&pair, 1, (1364, 4), 0.1), (1366, 0));
    assert_eq!(snap_edges(&pair, 1, (-1368, 0), 0.1), (-1366, 0));
    assert_eq!(snap_edges(&pair, 1, (1364, 10000), 0.1), (1364, 10000));
    assert_eq!(snap_edges(&pair, 1, (1460, 84), 0.01), (1460, 84));
}
