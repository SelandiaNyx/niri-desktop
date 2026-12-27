//! Unit tests for `niridesk_studio::domains` (constants, scroll math, sanitization, search
//! scoring, domain catalog purity, and coordinator widget lifecycle).
//!
//! - **What this file owns**: Pure-Rust, display-free edge-case tests covering module-level
//!   re-exports (`sanitize`, `score_search_match`, `scroll_math`, `STUDIO_CLAMP_*`,
//!   `STUDIO_DOMAINS` copy purity), plus the `run_on_adw_test_thread` lifecycle test for
//!   `DomainCoordinator` and `build_disclosure` / `build_segmented`.
//! - **Does NOT own**: Submodule-private internals already covered by `coordinator::tests`,
//!   `app_index::tests`, `widgets_kit::tests`, or `disclosure_segmented::tests`.
//! - **Constraints**: Zero `env::set_var`, zero hardcoded host paths, and no GTK display
//!   requirement outside the pre-existing `coordinator_unwraps_viewport_handles_hidden_cards_and_audits_ancestors`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};

use super::coordinator::*;
use super::sanitize::{
    is_bidi_or_invisible_format, sanitize_error_text, sanitize_single_line,
    sanitize_single_line_optional,
};
use super::*;
use crate::STUDIO_DOMAINS;

type ScrollYCase = (f64, f64, f64, f64);
type PillXCase = (f64, f64, f64, f64, f64);
type SearchRankCase = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    Option<u32>,
);
type TruncateCase = (&'static str, usize, &'static str);
type CopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WHITESPACE_SAMPLES: [char; 14] = [
    ' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}',
    '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if (ALL_17_BIDI_CHARS[i - 1] as u32) >= (ALL_17_BIDI_CHARS[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control or bidi character in {text:?}"
    );
}

fn assert_clean_single_language(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "copy must not be empty for {loc:?}");
    assert_eq!(
        text,
        text.trim(),
        "copy must not have outer whitespace for {loc:?}: {text:?}"
    );
    assert_no_control_or_bidi(text);
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language purity failed for {loc:?}: {text:?}"
    );
}

#[test]
fn domain_constants_and_bidi_table_satisfy_compile_time_invariants() {
    const { assert!(STUDIO_CLAMP_MAX_PX == 1120) };
    const { assert!(STUDIO_CLAMP_TIGHTEN_PX == 900) };
    const { assert!(STUDIO_CLAMP_TIGHTEN_PX < STUDIO_CLAMP_MAX_PX) };
    const { assert!(STUDIO_CLAMP_TIGHTEN_PX >= 600 && STUDIO_CLAMP_MAX_PX <= 1600) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(UNICODE_WHITESPACE_SAMPLES.len() == 14) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(UiLocale::ALL.len() == 2) };
    const { assert!(StudioTab::ALL.len() == 11) };
    const { assert!(STUDIO_DOMAINS.len() == StudioTab::ALL.len()) };

    // Confirm default index is constructible purely in memory without filesystem I/O.
    let _empty = DesktopAppIndex::default();
}

#[test]
fn settled_scroll_math_clamps_to_content_bounds_and_centers_subtab_pills() {
    let scroll_y_cases: [ScrollYCase; 15] = [
        (0.0, 1200.0, 600.0, 0.0),
        (-25.0, 1200.0, 600.0, 0.0),
        (10.0, 1200.0, 600.0, 0.0),
        (16.0, 1200.0, 600.0, 0.0),
        (16.5, 1200.0, 600.0, 0.5),
        (420.0, 1200.0, 600.0, 404.0),
        (616.0, 1200.0, 600.0, 600.0),
        (950.0, 1200.0, 600.0, 600.0),
        (250.0, 400.0, 600.0, 0.0),
        (250.0, 600.0, 600.0, 0.0),
        (f64::NAN, 1200.0, 600.0, 0.0),
        (100.0, f64::INFINITY, 600.0, 0.0),
        (100.0, 1200.0, f64::NEG_INFINITY, 0.0),
        (0.0, f64::MAX, -f64::MAX, 0.0),
        (f64::MAX, -f64::MAX, 0.0, 0.0),
    ];
    for (card_y, upper, page_size, expected) in scroll_y_cases {
        assert_eq!(
            compute_settled_scroll_y(card_y, upper, page_size),
            expected,
            "card_y={card_y} upper={upper} page_size={page_size}"
        );
    }

    // Monotonicity across a scrollable viewport.
    let mut prev = 0.0_f64;
    for y in (0..=2000).step_by(25) {
        let cur = compute_settled_scroll_y(f64::from(y), 1400.0, 500.0);
        assert!(cur >= prev, "scroll_y regressed at y={y}: {cur} < {prev}");
        assert!((0.0..=900.0).contains(&cur));
        prev = cur;
    }

    // Subtab pill horizontal centering, oversized pills, and non-finite guards.
    let pill_x_cases: [PillXCase; 13] = [
        (0.0, 120.0, 600.0, 700.0, 0.0),
        (40.0, 120.0, 1000.0, 500.0, 0.0),
        (440.0, 120.0, 1000.0, 500.0, 250.0),
        (880.0, 120.0, 1000.0, 500.0, 500.0),
        (200.0, 600.0, 1000.0, 500.0, 200.0),
        (750.0, 500.0, 1000.0, 500.0, 500.0),
        (-30.0, 600.0, 1000.0, 500.0, 0.0),
        (100.0, 80.0, 1000.0, 0.0, 0.0),
        (100.0, 80.0, 1000.0, -50.0, 0.0),
        (100.0, 80.0, f64::MAX, -10.0, 0.0),
        (f64::NAN, 80.0, 1000.0, 500.0, 0.0),
        (100.0, f64::INFINITY, 1000.0, 500.0, 0.0),
        (100.0, 80.0, 1000.0, f64::NAN, 0.0),
    ];
    for (left, width, upper, page_size, expected) in pill_x_cases {
        assert_eq!(
            compute_centered_pill_x(left, width, upper, page_size),
            expected,
            "left={left} width={width} upper={upper} page_size={page_size}"
        );
    }

    let mut prev_x = 0.0_f64;
    for left in (0..=1200).step_by(20) {
        let cur_x = compute_centered_pill_x(f64::from(left), 100.0, 1200.0, 480.0);
        assert!(
            cur_x >= prev_x,
            "pill_x regressed at left={left}: {cur_x} < {prev_x}"
        );
        assert!((0.0..=720.0).contains(&cur_x));
        prev_x = cur_x;
    }
}

#[test]
fn sanitize_error_text_strips_canonical_17_bidi_c0_c1_and_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi {ch:?}");
        assert_eq!(sanitize_error_text(&ch.to_string(), 32), "");
        assert_eq!(sanitize_error_text(&format!("left{ch}right"), 32), "leftright");
        assert_eq!(sanitize_error_text(&format!("left {ch}right"), 32), "left right");
        assert_eq!(sanitize_single_line_optional(&ch.to_string(), 32), None);
    }

    // Nearby non-format characters must not trigger false positives.
    for safe in ['a', ' ', '\n', '\t', '…', '中', '\u{061B}', '\u{200A}', '\u{2010}', '\u{FEFE}'] {
        assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
    }

    // All 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control scalars.
    let mut control_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        control_count += 1;
        let sample = format!("tokA{ch}tokB");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "tokA tokB"
        } else {
            "tokAtokB"
        };
        let cleaned = sanitize_error_text(&sample, 64);
        assert_eq!(cleaned, expected, "control {ch:?}");
        assert_no_control_or_bidi(&cleaned);
    }
    assert_eq!(control_count, 65);

    // All 14 Unicode whitespace samples collapse to a single ASCII space and trim at edges.
    for ws in UNICODE_WHITESPACE_SAMPLES {
        let sample = format!("{ws}{ws}alpha{ws}{ws}beta{ws}");
        assert_eq!(sanitize_error_text(&sample, 64), "alpha beta", "ws {ws:?}");
        assert_eq!(sanitize_single_line_optional(&ws.to_string(), 64), None);
    }

    let mut combined = String::from(" \u{202E}err\r\n\t\u{0085}\u{00A0}\u{3000}code");
    for ch in ALL_17_BIDI_CHARS {
        combined.push(ch);
    }
    combined.push_str("\x00\x07\x1b[31m\x7f! ");
    let cleaned = sanitize_error_text(&combined, 64);
    assert_eq!(cleaned, "err code[31m!");
    assert_eq!(cleaned, sanitize_single_line(&combined, 64));
    assert_no_control_or_bidi(&cleaned);
}

#[test]
fn sanitize_error_text_enforces_scalar_bounds_ellipsis_and_optional_empty_cases() {
    let cases: [TruncateCase; 13] = [
        ("", 16, ""),
        ("abc", 0, ""),
        ("abc", 1, "…"),
        ("a", 1, "a"),
        (" \r\n\t\x07\u{202E}\u{FEFF} ", 16, ""),
        ("alpha beta", 10, "alpha beta"),
        ("alpha beta", 7, "alpha…"),
        ("alpha beta", 6, "alpha…"),
        ("alpha beta", 5, "alph…"),
        ("alpha \x07", 5, "alpha"),
        ("你好世界测试", 6, "你好世界测试"),
        ("你好世界测试", 4, "你好世…"),
        ("🚀🔧🎯🔥", 3, "🚀🔧…"),
    ];
    for (raw, cap, expected) in cases {
        let out = sanitize_error_text(raw, cap);
        assert_eq!(out, expected, "raw={raw:?} cap={cap}");
        assert_eq!(out, sanitize_single_line(raw, cap));
        assert!(out.chars().count() <= cap, "exceeded cap={cap}: {out:?}");
        assert_no_control_or_bidi(&out);
        // Re-sanitizing an already sanitized output must be strictly idempotent.
        assert_eq!(sanitize_error_text(&out, cap), out);
    }

    assert_eq!(sanitize_single_line_optional("", 16), None);
    assert_eq!(sanitize_single_line_optional("abc", 0), None);
    assert_eq!(sanitize_single_line_optional(" \u{200B}\u{202E}\x07\n ", 16), None);
    assert_eq!(
        sanitize_single_line_optional("  ok\t\nline  ", 16),
        Some("ok line".to_string())
    );
    assert_eq!(
        sanitize_single_line_optional("你好世界测试", 4),
        Some("你好世…".to_string())
    );

    let repeated = "错误 ".repeat(50);
    let bounded = sanitize_error_text(&repeated, 19);
    assert!(bounded.ends_with('…'));
    assert!(!bounded.ends_with(" …"));
    assert!(bounded.chars().count() <= 19);
}

#[test]
fn score_search_match_covers_weights_multi_token_boundaries_case_and_rejection() {
    let cases: [SearchRankCase; 20] = [
        ("", &["PipeWire"], &[], Some(0)),
        ("   \t\u{00A0}\u{3000}  ", &["PipeWire"], &[], Some(0)),
        ("pipewire", &["PipeWire"], &[], Some(120)),
        ("pipe", &["PipeWire"], &[], Some(85)),
        ("wire", &["audio wire"], &[], Some(65)),
        ("wire", &["audio-wire"], &[], Some(65)),
        ("wire", &["audio_wire"], &[], Some(65)),
        ("wire", &["audio.wire"], &[], Some(65)),
        ("wire", &["audio/wire"], &[], Some(65)),
        ("wire", &["audio:wire"], &[], Some(65)),
        ("wire", &["audio(wire)"], &[], Some(65)),
        ("wire", &["audio[wire]"], &[], Some(65)),
        ("wire", &["pipewire"], &[], Some(45)),
        ("wire", &["audio]wire"], &[], Some(45)),
        ("wire", &[], &["wire"], Some(35)),
        ("wire", &[], &["audio-wire"], Some(25)),
        ("wire", &[], &["pipewire"], Some(15)),
        ("audio wire", &["Audio Engine"], &["pipewire"], Some(100)),
        ("audio missing", &["Audio Engine"], &["pipewire"], None),
        ("主题", &["", "外观与主题"], &["theme"], Some(45)),
    ];
    for (query, primary, secondary, expected) in cases {
        assert_eq!(
            score_search_match(query, primary, secondary),
            expected,
            "query={query:?} primary={primary:?} secondary={secondary:?}"
        );
    }

    // Best match across multiple primary fields wins regardless of field ordering.
    assert_eq!(
        score_search_match("niri", &["xniri", "niri", "niri-shell"], &[]),
        Some(120)
    );
    // Primary substring (45) beats secondary exact (35).
    assert_eq!(
        score_search_match("gpu", &["amdgpu"], &["gpu"]),
        Some(45)
    );
    // Unicode whitespace splits tokens identically to ASCII whitespace.
    assert_eq!(
        score_search_match("alpha\u{00A0}beta\u{3000}gamma", &["alpha"], &["my-beta", "xgamma"]),
        Some(120 + 25 + 15)
    );
    // Large multi-token query completes deterministically without overflow.
    let many_tokens = "ok ".repeat(100);
    assert_eq!(score_search_match(&many_tokens, &["ok"], &[]), Some(12_000));
}

#[test]
fn studio_domain_catalog_alignment_icons_and_pure_localized_copy() {
    let pairs: [CopyPair; 1] = [(
        "当前设备未检测到对应硬件，该模块已自动隐藏",
        "Hardware not detected on this machine; section hidden.",
    )];
    for (zh, en) in pairs {
        assert_clean_single_language(UiLocale::ZhCn, tr(UiLocale::ZhCn, zh, en));
        assert_clean_single_language(UiLocale::EnUs, tr(UiLocale::EnUs, zh, en));
    }

    for (idx, (desc, tab)) in STUDIO_DOMAINS.iter().zip(StudioTab::ALL).enumerate() {
        assert_eq!(desc.tab, tab, "STUDIO_DOMAINS[{idx}] drifted from StudioTab::ALL");
        assert_eq!(tab.index(), idx);
        assert!(
            desc.icon_name.ends_with("-symbolic"),
            "domain icon must be symbolic: {}",
            desc.icon_name
        );
        assert_no_control_or_bidi(desc.icon_name);
        for loc in UiLocale::ALL {
            assert_clean_single_language(loc, desc.title(loc));
            assert_clean_single_language(loc, desc.subtitle(loc));
        }
    }
}

#[test]
fn coordinator_unwraps_viewport_handles_hidden_cards_and_audits_ancestors() {
    crate::run_on_adw_test_thread(|| {
        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        toast_overlay.set_child(Some(&overlay_host));
        let win = gtk4::Window::new();
        win.set_child(Some(&toast_overlay));
        let coord = DomainCoordinator::new(toast_overlay, overlay_host.clone(), StudioTab::Home);

        let (scroller, page) = create_domain_scroller();
        overlay_host.set_child(Some(&scroller));
        let content_root = resolve_scroll_content_root(&scroller)
            .expect("ScrolledWindow must unwrap GtkViewport to its Clamp child");
        assert!(
            content_root.is::<libadwaita::Clamp>(),
            "resolved root must be Clamp, not GtkViewport"
        );

        let visible_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        visible_card.add_css_class("nd-domain-card");
        page.append(&visible_card);

        let hidden_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        hidden_card.add_css_class("nd-domain-card");
        hidden_card.set_visible(false);
        page.append(&hidden_card);

        // Even when the top-level GtkWindow has not been presented (`!visible_card.is_visible()`),
        // `is_card_visible_within_scroller` only rejects widgets actually hidden inside `scroller`.
        assert!(!visible_card.is_visible());
        assert!(is_card_visible_within_scroller(
            visible_card.upcast_ref(),
            &scroller
        ));
        assert!(!is_card_visible_within_scroller(
            hidden_card.upcast_ref(),
            &scroller
        ));

        coord.register_card("visible-test-card", &scroller, &visible_card);
        coord.register_card("hidden-test-card", &scroller, &hidden_card);

        assert_eq!(
            coord.registered_card_ids(),
            vec!["hidden-test-card", "visible-test-card"]
        );
        assert!(coord.card_belongs_to_ancestor("visible-test-card", &scroller));
        let unrelated = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        assert!(!coord.card_belongs_to_ancestor("visible-test-card", &unrelated));

        // Hidden card emits toast cleanly without flashing or panicking.
        for loc in UiLocale::ALL {
            coord.set_locale(loc);
            let msg = tr(
                loc,
                "当前设备未检测到对应硬件，该模块已自动隐藏",
                "Hardware not detected on this machine; section hidden.",
            );
            assert_eq!(validate_single_language_copy(loc, msg), Ok(()));
            coord.scroll_and_flash_card("hidden-test-card");
            assert!(!hidden_card.has_css_class("jump-flash"));
        }

        // Visible card acquires jump-flash and unmounts cleanly on rebuild.
        coord.scroll_and_flash_card("visible-test-card");
        assert!(visible_card.has_css_class("jump-flash"));

        // Card inside a collapsed `build_disclosure` keeps its parent chain & auto-expands before visibility checks.
        let folded_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        folded_card.add_css_class("nd-domain-card");
        let exp = build_disclosure("Advanced", Some("1"), false, &folded_card);
        page.append(&exp);
        assert!(!is_disclosure_expanded(&exp));
        coord.register_card("folded-test-card", &scroller, &folded_card);
        assert!(
            coord.card_belongs_to_ancestor("folded-test-card", &page),
            "collapsed build_disclosure must preserve full GTK parent chain"
        );
        coord.scroll_and_flash_card("folded-test-card");
        assert!(
            is_disclosure_expanded(&exp),
            "scroll_and_flash_card must auto-expand ancestor disclosure Revealer"
        );
        assert!(folded_card.has_css_class("jump-flash"));

        // SegmentedControl suppresses `on_select` during programmatic `set_active`.
        let fires = Rc::new(Cell::new(0_u32));
        let fires_c = Rc::clone(&fires);
        let seg = build_segmented(
            &[(1_u8, "One", None), (2_u8, "Two", Some("Second"))],
            1,
            move |_| fires_c.set(fires_c.get() + 1),
        );
        seg.set_active(2);
        assert_eq!(fires.get(), 0, "programmatic set_active must not fire callback");

        coord.clear_for_rebuild();
        assert!(coord.registered_card_ids().is_empty());
        win.close();
    });
}

#[test]
fn sanitize_and_bidi_adjacent_boundaries_plus_search_edge_cases() {
    // Adjacent non-format scalars immediately outside the 17 Bidi/invisible ranges must not match.
    for adjacent in [
        '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}',
        '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FF00}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(adjacent),
            "false positive at U+{:04X}",
            adjacent as u32
        );
    }

    // Combining diacritics survive; trailing Unicode whitespace before ellipsis is trimmed.
    assert_eq!(sanitize_single_line("cafe\u{0301}", 16), "cafe\u{0301}");
    assert_eq!(sanitize_single_line("ab\u{00A0}\u{3000}cd", 4), "ab…");
    assert_eq!(sanitize_single_line("alpha", usize::MAX), "alpha");
    assert_eq!(sanitize_single_line("🚀🔧", 1), "…");
    assert_eq!(sanitize_single_line("🚀🔧", 2), "🚀🔧");
    assert_eq!(
        sanitize_single_line_optional("\u{202E}ok\u{2069}", usize::MAX),
        Some("ok".to_string())
    );

    // Search scoring: case folding, duplicate tokens, empty haystack, and punctuation-only query.
    assert_eq!(score_search_match("PIPEWIRE", &["pipewire"], &[]), Some(120));
    assert_eq!(score_search_match("ok ok", &["ok"], &[]), Some(240));
    assert_eq!(score_search_match("missing", &[], &[]), None);
    assert_eq!(score_search_match("---", &["audio-wire"], &[]), None);
    assert_eq!(score_search_match("!!!", &["audio-wire"], &[]), None);

    // Scroll math: negative upper bounds and tiny positive subnormal values stay finite and >= 0.
    assert_eq!(compute_settled_scroll_y(10.0, -100.0, 500.0), 0.0);
    assert_eq!(compute_centered_pill_x(10.0, 20.0, -100.0, 500.0), 0.0);
    assert_eq!(compute_settled_scroll_y(f64::MIN_POSITIVE, 100.0, 50.0), 0.0);
    assert!(compute_centered_pill_x(f64::MIN_POSITIVE, 10.0, 100.0, 50.0).is_finite());
}
