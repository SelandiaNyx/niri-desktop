//! Pure-Rust unit tests for `tooltip_pill::surface`: compile-time timing/geometry constants,
//! 4-edge margin clamping across multi-DPI monitor profiles and extreme `i32` bounds, rich
//! width estimation bounds and CJK/badge/truncation math, `RailTooltipCopy` Bidi/control/whitespace
//! sanitization, fallback tooltip formatting, and compact network rate scaling.
//!
//! - **Does NOT own**: Full GTK4 widget presentation or identity resolver tests (those remain
//!   in `tooltip_pill/tests.rs`).
//! - **Runtime guarantees**: Zero GTK/Wayland/GPU display requirement, zero `env::set_var`, and
//!   zero hardcoded host paths.

use niridesk_ipc::DockEdge;

use super::super::identity::RailTooltipCopy;
use super::{
    TOOLTIP_EDGE_CLAMP_PX, TOOLTIP_RAIL_GAP_PX, TOOLTIP_SHOW_DELAY_MS, compute_tooltip_margins,
    estimate_tooltip_width_px_rich, format_gtk4_fallback_tooltip, format_rate_short,
};

type MarginCase = (DockEdge, i32, i32, i32, i32, i32, i32, (i32, i32));
type RateCase = (u64, &'static str);
type MonitorProfile = (i32, i32);

const ALL_EDGES: [DockEdge; 4] = [
    DockEdge::Top,
    DockEdge::Bottom,
    DockEdge::Left,
    DockEdge::Right,
];

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn surface_constants_match_expected_contract() {
    const {
        assert!(TOOLTIP_SHOW_DELAY_MS == 200);
        assert!(TOOLTIP_SHOW_DELAY_MS > 0 && TOOLTIP_SHOW_DELAY_MS <= 1_000);
        assert!(TOOLTIP_RAIL_GAP_PX == 6);
        assert!(TOOLTIP_EDGE_CLAMP_PX == 8);
        assert!(TOOLTIP_RAIL_GAP_PX > 0);
        assert!(TOOLTIP_EDGE_CLAMP_PX > TOOLTIP_RAIL_GAP_PX);
    }
    assert_eq!(TOOLTIP_SHOW_DELAY_MS, 200);
    assert_eq!(TOOLTIP_RAIL_GAP_PX, 6);
    assert_eq!(TOOLTIP_EDGE_CLAMP_PX, 8);
}

#[test]
fn compute_tooltip_margins_clamps_all_four_edges_and_small_monitors() {
    let cases: &[MarginCase] = &[
        // Top & Bottom horizontal edges: left clamp, centered, right clamp.
        (
            DockEdge::Top,
            0,
            12,
            1920,
            1080,
            220,
            44,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Top,
            960,
            12,
            1920,
            1080,
            220,
            44,
            (TOOLTIP_RAIL_GAP_PX, 850),
        ),
        (
            DockEdge::Top,
            1919,
            12,
            1920,
            1080,
            220,
            44,
            (TOOLTIP_RAIL_GAP_PX, 1920 - 220 - TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Bottom,
            0,
            1060,
            1920,
            1080,
            220,
            44,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Bottom,
            1919,
            1060,
            1920,
            1080,
            220,
            44,
            (TOOLTIP_RAIL_GAP_PX, 1920 - 220 - TOOLTIP_EDGE_CLAMP_PX),
        ),
        // Left & Right vertical edges: top clamp, centered, bottom clamp.
        (
            DockEdge::Left,
            20,
            0,
            1920,
            1080,
            180,
            40,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Left,
            20,
            540,
            1920,
            1080,
            180,
            40,
            (TOOLTIP_RAIL_GAP_PX, 520),
        ),
        (
            DockEdge::Left,
            20,
            1079,
            1920,
            1080,
            180,
            40,
            (TOOLTIP_RAIL_GAP_PX, 1080 - 40 - TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Right,
            1900,
            500,
            1920,
            1080,
            180,
            40,
            (TOOLTIP_RAIL_GAP_PX, 480),
        ),
        (
            DockEdge::Right,
            1900,
            2,
            1920,
            1080,
            180,
            40,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        // Degenerate narrow / zero-sized monitors fall back safely.
        (
            DockEdge::Top,
            10,
            10,
            100,
            100,
            300,
            150,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Bottom,
            0,
            0,
            0,
            0,
            120,
            40,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Right,
            50,
            50,
            16,
            16,
            16,
            16,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        // Odd pill dimensions round toward zero via integer division (`pill / 2`).
        (
            DockEdge::Top,
            200,
            20,
            1920,
            1080,
            101,
            33,
            (TOOLTIP_RAIL_GAP_PX, 150),
        ),
        (
            DockEdge::Left,
            20,
            200,
            1920,
            1080,
            101,
            33,
            (TOOLTIP_RAIL_GAP_PX, 184),
        ),
        // Exact boundary where pill fills monitor minus both safety margins.
        (
            DockEdge::Top,
            500,
            0,
            1000,
            600,
            984,
            40,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
        (
            DockEdge::Right,
            0,
            300,
            1000,
            600,
            200,
            584,
            (TOOLTIP_RAIL_GAP_PX, TOOLTIP_EDGE_CLAMP_PX),
        ),
    ];

    for &(edge, ax, ay, mw, mh, pw, ph, expected) in cases {
        assert_eq!(
            compute_tooltip_margins(edge, ax, ay, mw, mh, pw, ph),
            expected,
            "edge={edge:?} anchor=({ax},{ay}) mon=({mw},{mh}) pill=({pw},{ph})"
        );
    }
}

#[test]
fn compute_tooltip_margins_saturates_extremes_and_isolates_axes() {
    let extreme_vals = [i32::MIN, -10_000, -1, 0, 1, 10_000, i32::MAX];
    for edge in ALL_EDGES {
        for &anchor in &extreme_vals {
            for &mon in &[i32::MIN, -1, 0, 16, 1080, i32::MAX] {
                for &pill in &[i32::MIN, -500, -1, 0, 1, 44, 520, i32::MAX] {
                    let (cross, major) =
                        compute_tooltip_margins(edge, anchor, anchor, mon, mon, pill, pill);
                    assert_eq!(cross, TOOLTIP_RAIL_GAP_PX);
                    assert!(
                        major >= TOOLTIP_EDGE_CLAMP_PX,
                        "major={major} fell below clamp for edge={edge:?} anchor={anchor} mon={mon} pill={pill}"
                    );
                    if mon >= TOOLTIP_EDGE_CLAMP_PX * 2 {
                        let max_valid = mon - TOOLTIP_EDGE_CLAMP_PX;
                        assert!(
                            major <= max_valid,
                            "major={major} exceeded max_valid={max_valid} for edge={edge:?} anchor={anchor} mon={mon} pill={pill}"
                        );
                    }
                }
            }
        }
    }

    // Negative pill dimensions clamp to 0 so anchors never shift and bounds never inflate.
    for edge in ALL_EDGES {
        for &neg in &[-1, -500, i32::MIN] {
            assert_eq!(
                compute_tooltip_margins(edge, 400, 400, 1920, 1080, neg, neg),
                compute_tooltip_margins(edge, 400, 400, 1920, 1080, 0, 0),
                "edge={edge:?} neg={neg}"
            );
            assert_eq!(
                compute_tooltip_margins(edge, 10_000, 10_000, 1920, 1080, neg, neg),
                compute_tooltip_margins(edge, 10_000, 10_000, 1920, 1080, 0, 0),
                "edge={edge:?} neg={neg} right/bottom edge"
            );
        }
    }

    // Horizontal edges depend strictly on X axis; vertical edges depend strictly on Y axis.
    for edge in [DockEdge::Top, DockEdge::Bottom] {
        assert_eq!(
            compute_tooltip_margins(edge, 400, i32::MIN, 1920, 0, 200, i32::MAX),
            compute_tooltip_margins(edge, 400, i32::MAX, 1920, 4000, 200, 1),
        );
    }
    for edge in [DockEdge::Left, DockEdge::Right] {
        assert_eq!(
            compute_tooltip_margins(edge, i32::MIN, 400, 0, 1080, i32::MAX, 48),
            compute_tooltip_margins(edge, i32::MAX, 400, 4000, 1080, 1, 48),
        );
    }
}

#[test]
fn compute_tooltip_margins_keeps_pill_inside_diverse_multi_dpi_monitors() {
    let profiles: &[MonitorProfile] = &[
        (640, 480),   // Compact split / fallback floor
        (1280, 720),  // HD / 1.5x scaled FHD
        (1920, 1080), // FHD / 2x scaled 4K
        (2560, 1440), // QHD / 1.5x scaled 4K
        (3440, 1440), // Ultrawide 21:9
        (3840, 2160), // Native 4K 1x
        (1080, 1920), // Portrait secondary monitor
    ];
    let (pill_w, pill_h) = (260, 48);

    for &(mw, mh) in profiles {
        for edge in ALL_EDGES {
            for &anchor in &[-500, 0, TOOLTIP_EDGE_CLAMP_PX, mw / 2, mh / 2, mw, mh, 10_000] {
                let (cross, major) =
                    compute_tooltip_margins(edge, anchor, anchor, mw, mh, pill_w, pill_h);
                assert_eq!(cross, TOOLTIP_RAIL_GAP_PX);
                assert!(major >= TOOLTIP_EDGE_CLAMP_PX);
                let (extent, pill_span) = if edge.is_horizontal() {
                    (mw, pill_w)
                } else {
                    (mh, pill_h)
                };
                assert!(
                    major + pill_span <= extent - TOOLTIP_EDGE_CLAMP_PX,
                    "overflow on ({mw}x{mh}) edge={edge:?} anchor={anchor}: major={major}"
                );
            }
        }
    }
}

#[test]
fn estimate_tooltip_width_px_rich_respects_cjk_badges_caps_and_bounds() {
    let empty = RailTooltipCopy::new("", None, None);
    assert_eq!(estimate_tooltip_width_px_rich(&empty), 84);

    let tiny = RailTooltipCopy::new("A", None, None);
    assert_eq!(estimate_tooltip_width_px_rich(&tiny), 84);

    // Exact ASCII formula: 10 * 7 + 24 padding = 94 px.
    let ten_ascii = RailTooltipCopy::new("abcdefghij", None, None);
    assert_eq!(estimate_tooltip_width_px_rich(&ten_ascii), 94);

    // Exact non-ASCII formula: 10 * 13 + 24 padding = 154 px.
    let ten_cjk = RailTooltipCopy::new("系统音量调节面板一二", None, None);
    assert_eq!(estimate_tooltip_width_px_rich(&ten_cjk), 154);

    // Badge overhead adds `tech_px + 20` onto row 1.
    let base = RailTooltipCopy::new("abcdefghij", None, None);
    let with_badge = RailTooltipCopy::new("abcdefghij", Some("pw".into()), None);
    assert_eq!(
        estimate_tooltip_width_px_rich(&with_badge) - estimate_tooltip_width_px_rich(&base),
        2 * 7 + 20
    );

    // Accent / Cyrillic / emoji count as non-ASCII (13 px each): 8 ASCII + 3 `é` + 24 padding = 119.
    let accent = RailTooltipCopy::new("café résumé", None, None);
    assert_eq!(
        estimate_tooltip_width_px_rich(&accent),
        (8 * 7 + 3 * 13) + 24
    );

    // Row 2 dominates when wider than Row 1.
    let row2_wide = RailTooltipCopy::new(
        "Net",
        None,
        Some("123456789012345678901234567890".into()),
    );
    assert_eq!(estimate_tooltip_width_px_rich(&row2_wide), 30 * 7 + 24);

    // Per-field truncation caps inside `estimate_line_text_px`:
    // primary capped at 38 ASCII chars (38 * 7 + 24 = 290).
    let p38 = RailTooltipCopy::new("a".repeat(38), None, None);
    let p80 = RailTooltipCopy::new("a".repeat(80), None, None);
    assert_eq!(estimate_tooltip_width_px_rich(&p38), 38 * 7 + 24);
    assert_eq!(
        estimate_tooltip_width_px_rich(&p38),
        estimate_tooltip_width_px_rich(&p80)
    );

    // secondary capped at 56 ASCII chars (56 * 7 + 24 = 416).
    let s56 = RailTooltipCopy::new("x", None, Some("s".repeat(56)));
    let s120 = RailTooltipCopy::new("x", None, Some("s".repeat(120)));
    assert_eq!(estimate_tooltip_width_px_rich(&s56), 56 * 7 + 24);
    assert_eq!(
        estimate_tooltip_width_px_rich(&s56),
        estimate_tooltip_width_px_rich(&s120)
    );

    // tech_id capped at 24 ASCII chars (1 * 7 + 24 * 7 + 20 + 24 = 219).
    let t24 = RailTooltipCopy::new("x", Some("t".repeat(24)), None);
    let t60 = RailTooltipCopy::new("x", Some("t".repeat(60)), None);
    assert_eq!(estimate_tooltip_width_px_rich(&t24), 7 + 24 * 7 + 20 + 24);
    assert_eq!(
        estimate_tooltip_width_px_rich(&t24),
        estimate_tooltip_width_px_rich(&t60)
    );

    // Hard ceiling at 460 px.
    let huge = RailTooltipCopy::new(
        "超长标题".repeat(20),
        Some("very-long-tech-identifier-value".into()),
        Some("超长副标题内容用于测试最大宽度截断保护".repeat(5)),
    );
    assert_eq!(estimate_tooltip_width_px_rich(&huge), 460);
}

#[test]
fn rail_tooltip_copy_sanitizes_bidi_controls_unicode_whitespace_and_truncates() {
    let bidi_blob: String = CANONICAL_17_BIDI.into_iter().collect();
    let noisy = format!(
        " \t\r\n\u{000B}\u{000C}\u{0085}\u{00A0}\u{2003}\u{3000}{bidi_blob}Alpha\u{0007}\u{202E}\n\tBeta  "
    );
    let copy = RailTooltipCopy::new(
        noisy,
        Some(format!("{bidi_blob}  \r\n")),
        Some(format!("Line1\u{0085}Line2\u{001B}\u{2066}End{bidi_blob}")),
    );
    assert_eq!(copy.primary, "Alpha Beta");
    assert_eq!(copy.tech_id, None);
    assert_eq!(copy.secondary.as_deref(), Some("Line1 Line2End"));

    // Width estimation on Bidi-polluted input matches clean string (no ghost 13px width).
    let clean = RailTooltipCopy::new("Alpha Beta", None, None);
    assert_eq!(
        estimate_tooltip_width_px_rich(&RailTooltipCopy::new(
            format!("{bidi_blob}Alpha{bidi_blob} Beta{bidi_blob}"),
            None,
            None,
        )),
        estimate_tooltip_width_px_rich(&clean)
    );

    // Case-insensitive duplicate `tech_id` collapses to `None`.
    let dup = RailTooltipCopy::new("Steam", Some("STEAM".into()), None);
    assert_eq!(dup.tech_id, None);

    // Scalar-count truncation limits: primary 128, tech_id 96, secondary 192 (ending with `…`).
    let capped = RailTooltipCopy::new(
        "中".repeat(200),
        Some("é".repeat(150)),
        Some("🎵".repeat(250)),
    );
    assert_eq!(capped.primary.chars().count(), 128);
    assert!(capped.primary.ends_with('…'));
    assert_eq!(capped.tech_id.as_deref().unwrap().chars().count(), 96);
    assert!(capped.tech_id.as_deref().unwrap().ends_with('…'));
    assert_eq!(capped.secondary.as_deref().unwrap().chars().count(), 192);
    assert!(capped.secondary.as_deref().unwrap().ends_with('…'));
}

#[test]
fn format_gtk4_fallback_tooltip_handles_optional_fields_and_locale_purity() {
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

    let tech_only = RailTooltipCopy::new("Audio", Some("pipewire".into()), None);
    assert_eq!(format_gtk4_fallback_tooltip(&tech_only), "Audio (pipewire)");

    let bare = RailTooltipCopy::new("Deck", None, None);
    assert_eq!(format_gtk4_fallback_tooltip(&bare), "Deck");

    // Empty primary with tech_id omits leading space.
    let empty_primary_tech = RailTooltipCopy::new("", Some("tid".into()), None);
    assert_eq!(format_gtk4_fallback_tooltip(&empty_primary_tech), "(tid)");
    let ws_primary_tech = RailTooltipCopy::new(" \u{202E}\t\n", Some("tid".into()), Some("Info".into()));
    assert_eq!(format_gtk4_fallback_tooltip(&ws_primary_tech), "(tid)\nInfo");

    // Duplicate tech_id is suppressed so fallback never emits `"Steam (steam)"`.
    let dedup = RailTooltipCopy::new("Steam", Some("steam".into()), Some("Online".into()));
    assert_eq!(format_gtk4_fallback_tooltip(&dedup), "Steam\nOnline");

    // Embedded newlines / Bidi in source text cannot inject extra lines into the 2-line output.
    let injected = RailTooltipCopy::new(
        "Main\nFakeRow\u{202E}",
        Some("id\r\n1".into()),
        Some("Detail\nMore".into()),
    );
    let formatted = format_gtk4_fallback_tooltip(&injected);
    assert_eq!(formatted, "Main FakeRow (id 1)\nDetail More");
    assert_eq!(formatted.lines().count(), 2);
    assert!(!formatted.chars().any(|c| CANONICAL_17_BIDI.contains(&c)));

    // Formatter adds no stray cross-locale characters to pure EN or pure ZH strings.
    let en = format_gtk4_fallback_tooltip(&RailTooltipCopy::new(
        "System Audio",
        None,
        Some("Scroll to adjust volume".into()),
    ));
    assert!(en.is_ascii());

    let zh = format_gtk4_fallback_tooltip(&RailTooltipCopy::new(
        "系统音量",
        None,
        Some("滚轮调节音量".into()),
    ));
    assert!(!zh.chars().any(|c| c.is_ascii_alphabetic()));
}

#[test]
fn format_rate_short_scales_units_cleanly() {
    let cases: &[RateCase] = &[
        (0, "0 B/s"),
        (1, "1 B/s"),
        (999, "999 B/s"),
        (1_000, "1 KB/s"),
        (1_500, "1 KB/s"),
        (250_500, "250 KB/s"),
        (999_500, "999 KB/s"),
        (999_999, "999 KB/s"),
        (1_000_000, "1.0 MB/s"),
        (1_500_000, "1.5 MB/s"),
        (999_949_999, "999.9 MB/s"),
        (999_950_000, "1.00 GB/s"),
        (999_999_999, "1.00 GB/s"),
        (1_000_000_000, "1.00 GB/s"),
        (2_500_000_000, "2.50 GB/s"),
        (u64::MAX, "18446744073.71 GB/s"),
    ];
    for &(rate, expected) in cases {
        let out = format_rate_short(rate);
        assert_eq!(out, expected, "rate={rate}");
        assert!(out.is_ascii());
    }

    // Just below the 1 GB/s threshold promotes cleanly to GB/s instead of emitting "1000.0 MB/s".
    let edge_mb = format_rate_short(999_999_999);
    assert_eq!(edge_mb, "1.00 GB/s");
    assert!(!edge_mb.contains("NaN") && !edge_mb.contains("inf"));
}
