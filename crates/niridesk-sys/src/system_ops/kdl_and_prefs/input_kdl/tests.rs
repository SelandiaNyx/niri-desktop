//! Focused unit tests for `input_kdl` validation, comment handling, and default cursor invariants.
//!
//! - **What this file owns**: Fast pure-Rust unit tests covering `InputSettingsKdl` range
//!   rejection, quote-aware comment stripping, cursor block reset/defaults, and managed header
//!   emission.
//! - **Explicitly does NOT own**: Integration round-trips invoking `niri validate -c` (see
//!   `kdl_and_prefs/tests.rs`).

use super::InputSettingsKdl;

#[test]
fn validate_ranges_rejects_invalid_xkb_accel_cursor_and_warp_values() {
    let base = InputSettingsKdl::default();
    assert!(base.validate_ranges().is_ok());

    let bad_cases = [
        InputSettingsKdl {
            xkb_layout: "us;rm -rf /".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            repeat_delay_ms: 50,
            ..base.clone()
        },
        InputSettingsKdl {
            repeat_rate: 120,
            ..base.clone()
        },
        InputSettingsKdl {
            mouse_accel_speed: 1.5,
            ..base.clone()
        },
        InputSettingsKdl {
            touchpad_accel_profile: "custom".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            touchpad_scroll_method: "magic".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            touchpad_tap_button_map: Some("invalid".into()),
            ..base.clone()
        },
        InputSettingsKdl {
            cursor_hide_after_inactive_ms: Some(0),
            ..base.clone()
        },
        InputSettingsKdl {
            warp_mouse_to_focus: Some("corner".into()),
            ..base.clone()
        },
        InputSettingsKdl {
            xcursor_size: 12,
            ..base
        },
    ];

    for case in bad_cases {
        assert!(case.validate_ranges().is_err(), "expected error for {case:?}");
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
}
"#;
    let parsed = InputSettingsKdl::parse_kdl(with_comments);
    assert_eq!(parsed.xkb_layout, "us,de");
    assert_eq!(parsed.xkb_options, "grp:alt_shift_toggle");
    assert!(parsed.numlock);
    assert_eq!(parsed.xcursor_theme, "Adwaita");
    assert_eq!(parsed.xcursor_size, 24);
    assert!(!parsed.cursor_hide_when_typing);
    assert_eq!(parsed.cursor_hide_after_inactive_ms, None);
}

#[test]
fn render_kdl_emits_managed_header_and_escapes_cursor_theme_with_slashes() {
    let cfg = InputSettingsKdl {
        xcursor_theme: "Theme//Name".into(),
        xcursor_size: 32,
        ..InputSettingsKdl::default()
    };
    let Ok(rendered) = cfg.render_kdl() else {
        panic!("valid config must render");
    };
    assert!(rendered.starts_with("// Managed by NiriDesk Studio — validated via `niri validate -c`\n"));
    let reparsed = InputSettingsKdl::parse_kdl(&rendered);
    assert_eq!(reparsed.xcursor_theme, "Theme//Name");
    assert_eq!(reparsed.xcursor_size, 32);
    assert_eq!(reparsed, cfg);
}

#[test]
fn validate_ranges_rejects_bidi_control_non_finite_and_oversized_fields() {
    let base = InputSettingsKdl::default();
    let cases = [
        InputSettingsKdl {
            xkb_variant: "dvorak\n}".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            xkb_options: "grp:alt_shift_toggle\u{202E}".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            track_layout: "other".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            mouse_accel_speed: f64::NAN,
            ..base.clone()
        },
        InputSettingsKdl {
            touchpad_accel_speed: f64::INFINITY,
            ..base.clone()
        },
        InputSettingsKdl {
            mouse_scroll_factor: f64::NAN,
            ..base.clone()
        },
        InputSettingsKdl {
            mouse_scroll_factor: 9.0,
            ..base.clone()
        },
        InputSettingsKdl {
            xcursor_theme: "Adwaita\u{202E}".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            xcursor_theme: "../theme".into(),
            ..base.clone()
        },
        InputSettingsKdl {
            xkb_layout: "a".repeat(129),
            ..base
        },
    ];
    for case in cases {
        assert!(case.validate_ranges().is_err(), "expected error for {case:?}");
    }

    let non_finite_kdl = "input { touchpad { accel-speed NaN; }; mouse { accel-speed inf; scroll-factor -inf; }; }";
    let parsed = InputSettingsKdl::parse_kdl(non_finite_kdl);
    assert!(parsed.touchpad_accel_speed.is_finite());
    assert!(parsed.mouse_accel_speed.is_finite());
    assert!(parsed.mouse_scroll_factor.is_finite());
}
