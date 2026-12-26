//! Unit tests for `mangohud` submodules: slug/position parsing, heuristic preset
//! detection, `pci_dev` injection filtering, and preserved user-override deduplication.
//!
//! - **What this file owns**: Pure unit tests for `types`, `parse`, and `render`
//!   (the full filesystem roundtrip test stays in `gaming_and_affinity/tests.rs`).
//! - **Explicitly does NOT touch**: real user `$XDG_CONFIG_HOME` or GPU sysfs devices.

use super::parse::parse_mangohud_config;
use super::render::render_mangohud_config;
use super::types::{MangoHudPosition, MangoHudPreset};

#[test]
fn preset_and_position_slugs_roundtrip_and_accept_aliases() {
    for preset in MangoHudPreset::ALL {
        assert_eq!(MangoHudPreset::from_slug(preset.as_slug()), Some(preset));
    }
    assert_eq!(MangoHudPreset::from_slug("FPS_ONLY"), Some(MangoHudPreset::Minimal));
    assert_eq!(MangoHudPreset::from_slug(" bar "), Some(MangoHudPreset::Horizontal));
    assert_eq!(MangoHudPreset::from_slug("extended"), Some(MangoHudPreset::Detailed));
    assert_eq!(MangoHudPreset::from_slug("complete"), Some(MangoHudPreset::Full));
    assert_eq!(MangoHudPreset::from_slug("unknown"), None);

    for pos in MangoHudPosition::ALL {
        assert_eq!(MangoHudPosition::from_conf_value(pos.as_conf_value()), Some(pos));
    }
    assert_eq!(MangoHudPosition::from_conf_value(" TOP-RIGHT "), Some(MangoHudPosition::TopRight));
    assert_eq!(MangoHudPosition::from_conf_value("center"), None);
}

#[test]
fn parse_infers_preset_from_enabled_flags_when_header_missing() {
    let minimal = "fps_only\nposition=bottom-left\n";
    assert_eq!(
        parse_mangohud_config(minimal),
        (MangoHudPreset::Minimal, MangoHudPosition::BottomLeft, None)
    );

    let disabled_fps_only = "fps_only=0\nframe_timing=1\npci_dev=0000:01:00.0\n";
    assert_eq!(
        parse_mangohud_config(disabled_fps_only),
        (
            MangoHudPreset::Detailed,
            MangoHudPosition::TopLeft,
            Some("0000:01:00.0".to_string()),
        )
    );

    let inferred_full = "core_load\nio_read\nposition=bottom-right\n";
    assert_eq!(
        parse_mangohud_config(inferred_full),
        (MangoHudPreset::Full, MangoHudPosition::BottomRight, None)
    );

    let empty = "# comment only\n";
    assert_eq!(
        parse_mangohud_config(empty),
        (MangoHudPreset::Horizontal, MangoHudPosition::TopLeft, None)
    );
}

#[test]
fn render_filters_invalid_pci_dev_and_deduplicates_preserved_overrides() {
    let injected = render_mangohud_config(
        MangoHudPreset::Minimal,
        MangoHudPosition::TopRight,
        Some("0000:01:00.0\nfps_limit=1"),
        None,
    );
    assert!(!injected.contains("pci_dev="));
    assert!(!injected.contains("fps_limit=1"));

    let existing = "\
# old header
gpu_stats=0
fps_limit=144
FPS_LIMIT=60
toggle_hud=Shift_R+F12
font_size=22
";
    let rendered = render_mangohud_config(
        MangoHudPreset::Detailed,
        MangoHudPosition::BottomLeft,
        Some(" 0000:03:00.0 "),
        Some(existing),
    );
    assert!(rendered.contains("pci_dev=0000:03:00.0\n"));
    assert!(rendered.contains("position=bottom-left\n"));
    assert!(rendered.contains("fps_limit=144\n"));
    assert!(!rendered.contains("FPS_LIMIT=60"));
    assert!(rendered.contains("toggle_hud=Shift_R+F12\n"));
    assert!(rendered.contains("font_size=22\n"));
    assert!(!rendered.contains("gpu_stats=0"));
}

#[test]
fn parser_rejects_bidi_invalid_pci_dev_and_non_finite_overrides() {
    let poisoned = "\
pci_dev=0000:01:00.0\u{202E}
font_size=NaN
font_scale=inf
fps_limit=99999
toggle_hud=Shift_R+F12\u{202E}
fps_limit=60,120
";
    let (_, _, pci) = parse_mangohud_config(poisoned);
    assert_eq!(pci, None);

    let rendered = render_mangohud_config(
        MangoHudPreset::Minimal,
        MangoHudPosition::TopLeft,
        Some("0000:01:00.0\u{202E}"),
        Some(poisoned),
    );
    assert!(!rendered.contains("pci_dev="));
    assert!(!rendered.contains("font_size="));
    assert!(!rendered.contains("font_scale="));
    assert!(!rendered.contains("99999"));
    assert!(!rendered.contains("toggle_hud="));
    assert!(rendered.contains("fps_limit=60,120\n"));
}
