//! Unit tests for `tooltip_pill::surface`: pure margin clamping across all 4 `DockEdge`s,
//! rich width estimation bounds, fallback tooltip formatting, rate formatting, and shared
//! timing/geometry constants.
//!
//! - **Does NOT own**: Full GTK4 widget presentation or identity resolver tests (those remain
//!   in `tooltip_pill/tests.rs`).

use niridesk_ipc::DockEdge;

use super::super::identity::RailTooltipCopy;
use super::{
    TOOLTIP_EDGE_CLAMP_PX, TOOLTIP_RAIL_GAP_PX, TOOLTIP_SHOW_DELAY_MS, compute_tooltip_margins,
    estimate_tooltip_width_px_rich, format_gtk4_fallback_tooltip, format_rate_short,
};

#[test]
fn surface_constants_match_expected_contract() {
    assert_eq!(TOOLTIP_SHOW_DELAY_MS, 200);
    assert_eq!(TOOLTIP_RAIL_GAP_PX, 6);
    assert_eq!(TOOLTIP_EDGE_CLAMP_PX, 8);
}

#[test]
fn compute_tooltip_margins_clamps_all_four_edges_and_small_monitors() {
    // Bottom horizontal edge clamps cleanly at both ends.
    assert_eq!(
        compute_tooltip_margins(DockEdge::Bottom, 0, 1060, 1920, 1080, 220, 44),
        (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX)
    );
    assert_eq!(
        compute_tooltip_margins(DockEdge::Bottom, 1919, 1060, 1920, 1080, 220, 44),
        (TOOLTIP_RAIL_GAP_PX, 1920 - 220 - TOOLTIP_EDGE_CLAMP_PX)
    );

    // Right vertical edge centers normally and clamps at top/bottom.
    assert_eq!(
        compute_tooltip_margins(DockEdge::Right, 1900, 500, 1920, 1080, 180, 40),
        (TOOLTIP_RAIL_GAP_PX, 480)
    );
    assert_eq!(
        compute_tooltip_margins(DockEdge::Right, 1900, 2, 1920, 1080, 180, 40),
        (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX)
    );

    // Degenerate narrow monitor falls back to safety margin without panicking.
    assert_eq!(
        compute_tooltip_margins(DockEdge::Top, 10, 10, 100, 100, 300, 150),
        (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX)
    );

    // Extreme i32 inputs saturate cleanly without overflow or min > max panics.
    assert_eq!(
        compute_tooltip_margins(DockEdge::Top, i32::MIN, 0, i32::MIN, 100, i32::MAX, 40),
        (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX)
    );
    assert_eq!(
        compute_tooltip_margins(DockEdge::Left, 0, i32::MAX, 100, i32::MIN, 120, i32::MAX),
        (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX)
    );
}

#[test]
fn estimate_tooltip_width_px_rich_respects_cjk_badges_and_bounds() {
    let tiny = RailTooltipCopy::new("A", None, None);
    assert_eq!(estimate_tooltip_width_px_rich(&tiny), 84);

    let ascii_only = RailTooltipCopy::new("System Audio", None, None);
    let with_badge = RailTooltipCopy::new("System Audio", Some("pipewire".into()), None);
    assert!(estimate_tooltip_width_px_rich(&with_badge) > estimate_tooltip_width_px_rich(&ascii_only));

    let cjk = RailTooltipCopy::new("系统音量调节面板", None, None);
    assert!(estimate_tooltip_width_px_rich(&cjk) > estimate_tooltip_width_px_rich(&ascii_only));

    let huge = RailTooltipCopy::new(
        "超长标题".repeat(20),
        Some("very-long-tech-identifier-value".into()),
        Some("超长副标题内容用于测试最大宽度截断保护".repeat(5)),
    );
    assert_eq!(estimate_tooltip_width_px_rich(&huge), 460);
}

#[test]
fn format_gtk4_fallback_tooltip_handles_optional_fields() {
    let full = RailTooltipCopy::new(
        "Fcitx5 Input",
        Some("fcitx5".into()),
        Some("Click menu".into()),
    );
    assert_eq!(
        format_gtk4_fallback_tooltip(&full),
        "Fcitx5 Input (fcitx5)\nClick menu"
    );

    let no_tech = RailTooltipCopy::new("Clock", None, Some("Open calendar".into()));
    assert_eq!(
        format_gtk4_fallback_tooltip(&no_tech),
        "Clock\nOpen calendar"
    );

    let bare = RailTooltipCopy::new("Deck", None, None);
    assert_eq!(format_gtk4_fallback_tooltip(&bare), "Deck");
}

#[test]
fn format_rate_short_scales_units_cleanly() {
    assert_eq!(format_rate_short(0), "0 B/s");
    assert_eq!(format_rate_short(999), "999 B/s");
    assert_eq!(format_rate_short(1_000), "1 KB/s");
    assert_eq!(format_rate_short(250_500), "250 KB/s");
    assert_eq!(format_rate_short(1_500_000), "1.5 MB/s");
    assert_eq!(format_rate_short(2_500_000_000), "2.50 GB/s");
}
