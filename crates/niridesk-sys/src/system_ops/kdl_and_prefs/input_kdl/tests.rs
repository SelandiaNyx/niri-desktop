//! Focused unit tests for `input_kdl` validation, comment handling, escaping, and cursor defaults.
//!
//! - **What this file owns**: Fast pure-Rust unit tests covering `InputSettingsKdl` range/cap
//!   rejection, canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace matrices,
//!   non-finite floats, quote-aware comment stripping, section reset/off semantics, escape
//!   round-trips, and managed header/omission invariants.
//! - **Explicitly does NOT own**: Integration round-trips invoking `niri validate -c` (see
//!   `kdl_and_prefs/tests.rs`).

use super::InputSettingsKdl;

type CfgMut = fn(&mut InputSettingsKdl);
type BadCase = (&'static str, CfgMut);

const CANONICAL_BIDI_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const C0_DEL_C1_CONTROLS: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

const UNICODE_WHITESPACES: [char; 25] = [
    '\t', '\n', '\x0B', '\x0C', '\r', ' ', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
    '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(CANONICAL_BIDI_INVISIBLE.len() == 17);
    assert!(C0_DEL_C1_CONTROLS.len() == 65);
    assert!(UNICODE_WHITESPACES.len() == 25);
    assert!(C0_DEL_C1_CONTROLS[0] == '\0');
    assert!(C0_DEL_C1_CONTROLS[31] == '\u{001F}');
    assert!(C0_DEL_C1_CONTROLS[32] == '\u{007F}');
    assert!(C0_DEL_C1_CONTROLS[33] == '\u{0080}');
    assert!(C0_DEL_C1_CONTROLS[64] == '\u{009F}');
};

#[test]
fn validate_ranges_rejects_invalid_xkb_accel_cursor_and_warp_values() {
    let base = InputSettingsKdl::default();
    assert!(base.validate_ranges().is_ok());

    let bad_cases: &[BadCase] = &[
        ("xkb_layout shell inject", |c| c.xkb_layout = "us;rm -rf /".into()),
        ("xkb_layout empty", |c| c.xkb_layout.clear()),
        ("xkb_layout whitespace", |c| c.xkb_layout = "   ".into()),
        ("xkb_variant shell inject", |c| c.xkb_variant = "dvorak\n}".into()),
        ("xkb_options brace", |c| c.xkb_options = "grp:{bad}".into()),
        ("track_layout invalid", |c| c.track_layout = "other".into()),
        ("repeat_delay low", |c| c.repeat_delay_ms = 50),
        ("repeat_rate high", |c| c.repeat_rate = 120),
        ("mouse_accel_speed high", |c| c.mouse_accel_speed = 1.5),
        ("touchpad_accel_speed low", |c| c.touchpad_accel_speed = -1.5),
        ("mouse_accel_profile invalid", |c| c.mouse_accel_profile = "fast".into()),
        ("touchpad_accel_profile invalid", |c| c.touchpad_accel_profile = "custom".into()),
        ("touchpad_scroll_method invalid", |c| c.touchpad_scroll_method = "magic".into()),
        ("touchpad_tap_button_map invalid", |c| c.touchpad_tap_button_map = Some("invalid".into())),
        ("cursor_hide_after_inactive_ms zero", |c| c.cursor_hide_after_inactive_ms = Some(0)),
        ("warp_mouse_to_focus invalid", |c| c.warp_mouse_to_focus = Some("corner".into())),
        ("xcursor_size small", |c| c.xcursor_size = 12),
    ];

    for (label, mutate) in bad_cases {
        let mut cfg = base.clone();
        mutate(&mut cfg);
        assert!(
            cfg.validate_ranges().is_err(),
            "expected error for case={label}: {cfg:?}"
        );
    }
}

#[test]
fn validate_ranges_boundary_caps_and_exact_endpoints() {
    let base = InputSettingsKdl::default();

    // Valid exact endpoints
    let ok_cases: &[(&str, CfgMut)] = &[
        ("xkb_layout len 128", |c| c.xkb_layout = "a".repeat(128)),
        ("xkb_layout punctuation", |c| c.xkb_layout = "us,de-nodeadkeys_v2+alt".into()),
        ("xkb_variant empty", |c| c.xkb_variant.clear()),
        ("xkb_variant len 128", |c| c.xkb_variant = "v".repeat(128)),
        ("xkb_options len 256", |c| c.xkb_options = "o".repeat(256)),
        ("xkb_options colon space", |c| c.xkb_options = "grp:alt_shift_toggle caps:escape".into()),
        // NOTE: `xkb_options` allows ASCII space without trimming check, so spaces-only passes
        // `validate_ranges()` and is omitted by `render_kdl()`.
        ("xkb_options spaces only", |c| c.xkb_options = "   ".into()),
        ("track_layout global", |c| c.track_layout = "global".into()),
        ("track_layout window", |c| c.track_layout = "window".into()),
        ("repeat_delay 100", |c| c.repeat_delay_ms = 100),
        ("repeat_delay 2000", |c| c.repeat_delay_ms = 2000),
        ("repeat_rate 1", |c| c.repeat_rate = 1),
        ("repeat_rate 100", |c| c.repeat_rate = 100),
        ("mouse_accel -1.0", |c| c.mouse_accel_speed = -1.0),
        ("mouse_accel -0.0", |c| c.mouse_accel_speed = -0.0),
        ("mouse_accel 1.0", |c| c.mouse_accel_speed = 1.0),
        ("touchpad_accel -1.0", |c| c.touchpad_accel_speed = -1.0),
        ("touchpad_accel 1.0", |c| c.touchpad_accel_speed = 1.0),
        ("mouse_scroll_factor 0.1", |c| c.mouse_scroll_factor = 0.1),
        ("mouse_scroll_factor 5.0", |c| c.mouse_scroll_factor = 5.0),
        ("mouse_accel_profile flat", |c| c.mouse_accel_profile = "flat".into()),
        ("mouse_accel_profile adaptive", |c| c.mouse_accel_profile = "adaptive".into()),
        ("scroll_method two-finger", |c| c.touchpad_scroll_method = "two-finger".into()),
        ("scroll_method edge", |c| c.touchpad_scroll_method = "edge".into()),
        ("scroll_method on-button-down", |c| c.touchpad_scroll_method = "on-button-down".into()),
        ("scroll_method no-scroll", |c| c.touchpad_scroll_method = "no-scroll".into()),
        ("tap_button_map none", |c| c.touchpad_tap_button_map = None),
        ("tap_button_map lrm", |c| c.touchpad_tap_button_map = Some("left-right-middle".into())),
        ("tap_button_map lmr", |c| c.touchpad_tap_button_map = Some("left-middle-right".into())),
        ("hide_after none", |c| c.cursor_hide_after_inactive_ms = None),
        ("hide_after 1", |c| c.cursor_hide_after_inactive_ms = Some(1)),
        ("hide_after 600000", |c| c.cursor_hide_after_inactive_ms = Some(600_000)),
        ("warp none", |c| c.warp_mouse_to_focus = None),
        ("warp empty", |c| c.warp_mouse_to_focus = Some(String::new())),
        ("warp center-xy", |c| c.warp_mouse_to_focus = Some("center-xy".into())),
        ("warp center-xy-always", |c| c.warp_mouse_to_focus = Some("center-xy-always".into())),
        ("xcursor_theme len 128", |c| c.xcursor_theme = "t".repeat(128)),
        // NOTE: `validate_ranges()` accepts empty `xcursor_theme`; `render_kdl()` omits it.
        ("xcursor_theme empty", |c| c.xcursor_theme.clear()),
        ("xcursor_size 16", |c| c.xcursor_size = 16),
        ("xcursor_size 96", |c| c.xcursor_size = 96),
        ("gestures endpoints", |c| {
            c.gestures.dnd_edge_view_scroll_trigger_width = 500;
            c.gestures.dnd_edge_workspace_switch_trigger_height = 500;
            c.gestures.dnd_edge_view_scroll_delay_ms = 5000;
            c.gestures.dnd_edge_workspace_switch_delay_ms = 5000;
            c.gestures.dnd_edge_view_scroll_max_speed = 10_000;
            c.gestures.dnd_edge_workspace_switch_max_speed = 10_000;
        }),
    ];
    for (label, mutate) in ok_cases {
        let mut cfg = base.clone();
        mutate(&mut cfg);
        assert!(cfg.validate_ranges().is_ok(), "expected Ok for case={label}: {cfg:?}");
    }

    // Just-out-of-bounds endpoints
    let bad_cases: &[BadCase] = &[
        ("xkb_layout len 129", |c| c.xkb_layout = "a".repeat(129)),
        ("xkb_variant len 129", |c| c.xkb_variant = "v".repeat(129)),
        ("xkb_options len 257", |c| c.xkb_options = "o".repeat(257)),
        ("repeat_delay 99", |c| c.repeat_delay_ms = 99),
        ("repeat_delay 2001", |c| c.repeat_delay_ms = 2001),
        ("repeat_rate 0", |c| c.repeat_rate = 0),
        ("repeat_rate 101", |c| c.repeat_rate = 101),
        ("mouse_accel -1.0001", |c| c.mouse_accel_speed = -1.0001),
        ("mouse_accel 1.0001", |c| c.mouse_accel_speed = 1.0001),
        ("touchpad_accel -1.0001", |c| c.touchpad_accel_speed = -1.0001),
        ("touchpad_accel 1.0001", |c| c.touchpad_accel_speed = 1.0001),
        ("scroll_factor 0.0999", |c| c.mouse_scroll_factor = 0.0999),
        ("scroll_factor 5.0001", |c| c.mouse_scroll_factor = 5.0001),
        ("hide_after 600001", |c| c.cursor_hide_after_inactive_ms = Some(600_001)),
        ("xcursor_theme len 129", |c| c.xcursor_theme = "t".repeat(129)),
        ("xcursor_size 15", |c| c.xcursor_size = 15),
        ("xcursor_size 97", |c| c.xcursor_size = 97),
        ("gesture trigger_width 0", |c| c.gestures.dnd_edge_view_scroll_trigger_width = 0),
        ("gesture trigger_width 501", |c| c.gestures.dnd_edge_view_scroll_trigger_width = 501),
        ("gesture trigger_height 0", |c| c.gestures.dnd_edge_workspace_switch_trigger_height = 0),
        ("gesture delay_ms 5001", |c| c.gestures.dnd_edge_view_scroll_delay_ms = 5001),
        ("gesture max_speed 0", |c| c.gestures.dnd_edge_workspace_switch_max_speed = 0),
        ("gesture max_speed 10001", |c| c.gestures.dnd_edge_view_scroll_max_speed = 10_001),
    ];
    for (label, mutate) in bad_cases {
        let mut cfg = base.clone();
        mutate(&mut cfg);
        assert!(cfg.validate_ranges().is_err(), "expected Err for case={label}: {cfg:?}");
    }
}

#[test]
fn validate_ranges_rejects_bidi_controls_and_unicode_whitespace_matrices() {
    let base = InputSettingsKdl::default();
    let assert_all_fields_err = |ch: char, kind: &str, check_theme: bool| {
        let s = format!("us{ch}");
        for (name, cfg) in [
            ("xkb_layout", InputSettingsKdl { xkb_layout: s.clone(), ..base.clone() }),
            ("xkb_variant", InputSettingsKdl { xkb_variant: s.clone(), ..base.clone() }),
            ("xkb_options", InputSettingsKdl { xkb_options: s, ..base.clone() }),
        ] {
            if !(name == "xkb_options" && ch == ' ') {
                assert!(cfg.validate_ranges().is_err(), "{name} accepted {kind} U+{:04X}", ch as u32);
            }
        }
        if check_theme {
            let theme = InputSettingsKdl { xcursor_theme: format!("Adwaita{ch}"), ..base.clone() };
            assert!(theme.validate_ranges().is_err(), "xcursor_theme accepted {kind} U+{:04X}", ch as u32);
        }
    };

    for ch in CANONICAL_BIDI_INVISIBLE {
        assert_all_fields_err(ch, "Bidi/invisible", true);
    }
    for ch in C0_DEL_C1_CONTROLS {
        assert_all_fields_err(ch, "control", true);
    }
    for ch in UNICODE_WHITESPACES {
        assert_all_fields_err(ch, "whitespace", false);
        // NOTE: `xcursor_theme` only rejects len>128, `..`, and `has_control_or_bidi`, so
        // non-control Unicode spaces like U+00A0 or U+3000 pass validation unless tightened.
        let theme = InputSettingsKdl { xcursor_theme: format!("Adwaita{ch}"), ..base.clone() };
        assert_eq!(
            theme.validate_ranges().is_err(),
            ch.is_control(),
            "unexpected xcursor_theme result for whitespace U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn validate_ranges_rejects_non_finite_floats_and_path_traversal() {
    let base = InputSettingsKdl::default();
    for bad_f in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            InputSettingsKdl {
                mouse_accel_speed: bad_f,
                ..base.clone()
            }
            .validate_ranges()
            .is_err()
        );
        assert!(
            InputSettingsKdl {
                touchpad_accel_speed: bad_f,
                ..base.clone()
            }
            .validate_ranges()
            .is_err()
        );
        assert!(
            InputSettingsKdl {
                mouse_scroll_factor: bad_f,
                ..base.clone()
            }
            .validate_ranges()
            .is_err()
        );
    }

    for bad_theme in ["..", "../theme", "foo/../bar", "theme.."] {
        assert!(
            InputSettingsKdl {
                xcursor_theme: bad_theme.into(),
                ..base.clone()
            }
            .validate_ranges()
            .is_err(),
            "expected error for traversal theme {bad_theme:?}"
        );
    }
}

#[test]
fn parse_kdl_ignores_comments_and_preserves_default_cursor_invariants() {
    let empty = InputSettingsKdl::parse_kdl("");
    assert_eq!(empty, InputSettingsKdl::default());
    assert_eq!(empty.xcursor_theme, "Adwaita");
    assert_eq!(empty.xcursor_size, 24);
    assert!(empty.cursor_hide_when_typing);
    assert_eq!(empty.cursor_hide_after_inactive_ms, Some(3000));

    let with_comments = r#"
// top comment with cursor { xcursor-size 96 }
input {
    keyboard {
        xkb {
            layout "us,de" // inline comment
            options "grp:alt_shift_toggle"
        }
        // numlock off
        numlock
    }
}
cursor {
    // Only flags omitted: theme/size stay at defaults, hide flags reset when block opens
    xcursor-theme "Quote\"//Name" // trailing comment after escaped quote
}
"#;
    let parsed = InputSettingsKdl::parse_kdl(with_comments);
    assert_eq!(parsed.xkb_layout, "us,de");
    assert_eq!(parsed.xkb_options, "grp:alt_shift_toggle");
    assert!(parsed.numlock);
    assert_eq!(parsed.xcursor_theme, "Quote\"//Name");
    assert_eq!(parsed.xcursor_size, 24);
    assert!(!parsed.cursor_hide_when_typing);
    assert_eq!(parsed.cursor_hide_after_inactive_ms, None);
}

#[test]
fn parse_kdl_section_resets_flags_and_handles_off_and_unbalanced_braces() {
    // Opening empty blocks resets owning boolean/optional fields without touching others.
    let emptied = r#"
input {
    keyboard { }
    touchpad { }
    mouse { }
}
cursor { }
gestures {
    hot-corners { off; }
}
"#;
    let p = InputSettingsKdl::parse_kdl(emptied);
    assert!(!p.workspace_auto_back_and_forth);
    assert_eq!(p.warp_mouse_to_focus, None);
    assert!(!p.numlock);
    assert!(p.xkb_variant.is_empty());
    assert!(p.xkb_options.is_empty());
    assert!(!p.touchpad_tap);
    assert!(!p.touchpad_dwt);
    assert!(!p.touchpad_natural_scroll);
    assert!(!p.touchpad_left_handed);
    assert!(!p.touchpad_disabled_on_external_mouse);
    assert_eq!(p.touchpad_tap_button_map, None);
    assert!(!p.mouse_natural_scroll);
    assert!(!p.mouse_left_handed);
    assert!(!p.cursor_hide_when_typing);
    assert_eq!(p.cursor_hide_after_inactive_ms, None);
    assert!(!p.gestures.any_hot_corner_enabled());

    // Extra closing braces saturate depth at 0 instead of panicking or poisoning later blocks.
    let unbalanced = "}}}}\ninput {\n    warp-mouse-to-focus mode=\"center-xy\"\n}\n";
    let pu = InputSettingsKdl::parse_kdl(unbalanced);
    assert_eq!(pu.warp_mouse_to_focus.as_deref(), Some("center-xy"));

    // NOTE: Flag parsers check `find_kdl_token(line, "off").is_none()` across the entire line, so
    // a semicolon-joined `numlock; track-layout off` suppresses `numlock`.
    let same_line_off = "input {\n    keyboard {\n        numlock; off\n    }\n}\n";
    assert!(!InputSettingsKdl::parse_kdl(same_line_off).numlock);

    // Non-finite floats and malformed numbers are ignored cleanly.
    let non_finite_kdl = r#"
input {
    keyboard {
        repeat-delay notanumber
        repeat-rate -5
    }
    touchpad {
        accel-speed NaN
    }
    mouse {
        accel-speed inf
        scroll-factor -inf
    }
}
"#;
    let pn = InputSettingsKdl::parse_kdl(non_finite_kdl);
    assert_eq!(pn.repeat_delay_ms, 250);
    assert_eq!(pn.repeat_rate, 40);
    assert!(pn.touchpad_accel_speed.is_finite());
    assert!(pn.mouse_accel_speed.is_finite());
    assert!(pn.mouse_scroll_factor.is_finite());
}

#[test]
fn render_kdl_roundtrip_escapes_and_scroll_factor_omission_band() {
    let cfg = InputSettingsKdl {
        xkb_layout: "us,jp".into(),
        xkb_variant: "altgr-intl".into(),
        xkb_options: "grp:alt_shift_toggle".into(),
        repeat_delay_ms: 300,
        repeat_rate: 55,
        numlock: false,
        track_layout: "window".into(),
        mouse_accel_speed: -0.25,
        mouse_accel_profile: "adaptive".into(),
        mouse_natural_scroll: true,
        mouse_left_handed: true,
        mouse_scroll_factor: 1.75,
        touchpad_tap: false,
        touchpad_dwt: false,
        touchpad_natural_scroll: false,
        touchpad_accel_speed: 0.4,
        touchpad_accel_profile: "flat".into(),
        touchpad_scroll_method: "edge".into(),
        touchpad_left_handed: true,
        touchpad_disabled_on_external_mouse: true,
        workspace_auto_back_and_forth: false,
        xcursor_theme: "Theme//\"A\\B".into(),
        xcursor_size: 32,
        cursor_hide_when_typing: false,
        touchpad_tap_button_map: Some("left-middle-right".into()),
        cursor_hide_after_inactive_ms: Some(1500),
        warp_mouse_to_focus: Some("center-xy-always".into()),
        gestures: super::super::gestures_overview_kdl::GesturesSettingsKdl {
            hot_corners_top_left: true,
            hot_corners_top_right: true,
            hot_corners_bottom_left: true,
            hot_corners_bottom_right: true,
            dnd_edge_view_scroll_enabled: true,
            dnd_edge_view_scroll_trigger_width: 48,
            dnd_edge_view_scroll_delay_ms: 250,
            dnd_edge_view_scroll_max_speed: 1800,
            dnd_edge_workspace_switch_enabled: true,
            dnd_edge_workspace_switch_trigger_height: 36,
            dnd_edge_workspace_switch_delay_ms: 180,
            dnd_edge_workspace_switch_max_speed: 1400,
        },
    };
    let Ok(rendered) = cfg.render_kdl() else {
        panic!("valid config must render");
    };
    assert!(
        rendered.starts_with("// Managed by NiriDesk Studio — validated via `niri validate -c`\n")
    );
    let reparsed = InputSettingsKdl::parse_kdl(&rendered);
    assert_eq!(reparsed, cfg);

    // Empty `warp_mouse_to_focus` renders bare flag without `mode=`.
    let warp_bare = InputSettingsKdl {
        warp_mouse_to_focus: Some(String::new()),
        ..InputSettingsKdl::default()
    };
    let Ok(warp_kdl) = warp_bare.render_kdl() else {
        panic!("bare warp must render");
    };
    assert!(warp_kdl.contains("    warp-mouse-to-focus\n"));
    assert_eq!(
        InputSettingsKdl::parse_kdl(&warp_kdl).warp_mouse_to_focus,
        Some(String::new())
    );

    // Scroll factor within +/-0.01 of 1.0 is omitted on render and reparses as 1.0.
    // NOTE: In IEEE 754 f64, `(0.99_f64 - 1.0).abs()` and `(1.01_f64 - 1.0).abs()` are slightly
    // above `0.01`, so `render.rs` emits `0.99` and `1.01` while omitting `0.995..=1.005`.
    for omitted in [0.995, 1.0, 1.005] {
        let c = InputSettingsKdl {
            mouse_scroll_factor: omitted,
            ..InputSettingsKdl::default()
        };
        let Ok(kdl) = c.render_kdl() else {
            panic!("valid scroll factor must render");
        };
        assert!(!kdl.contains("scroll-factor"), "expected omission for {omitted}");
    }
    for emitted in [0.1, 0.98, 0.99, 1.01, 1.02, 5.0] {
        let c = InputSettingsKdl {
            mouse_scroll_factor: emitted,
            ..InputSettingsKdl::default()
        };
        let Ok(kdl) = c.render_kdl() else {
            panic!("valid scroll factor must render");
        };
        assert!(kdl.contains("scroll-factor"), "expected emission for {emitted}");
    }

    // Invalid config refuses to render.
    let bad = InputSettingsKdl {
        xcursor_size: 8,
        ..InputSettingsKdl::default()
    };
    assert!(bad.render_kdl().is_err());

    // Whitespace-only xkb_options and empty xcursor_theme are omitted when rendered.
    let omitted_fields = InputSettingsKdl {
        xkb_options: "   ".into(),
        xcursor_theme: String::new(),
        ..InputSettingsKdl::default()
    };
    let Ok(omitted_kdl) = omitted_fields.render_kdl() else {
        panic!("omitted fields config must render");
    };
    assert!(!omitted_kdl.contains("options \""));
    assert!(!omitted_kdl.contains("xcursor-theme \""));
}
