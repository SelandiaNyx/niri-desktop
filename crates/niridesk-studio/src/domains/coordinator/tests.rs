//! Focused unit tests for `domains::coordinator` covering toast sanitization, scroll math bounds,
//! single-language copy purity, weak card lifecycle, re-entrant theme listeners, and `SourceId`
//! cancellation.
//!
//! - **What this file owns**: Pure-Rust, display-free edge-case tests for `sanitize_toast_text`,
//!   `scroll_math`, and toast copy purity, plus the existing `run_on_adw_test_thread` lifecycle
//!   verification for `DomainCoordinator`.
//! - **Constraints**: Zero `env::set_var`, zero hardcoded host paths, and no new GTK display
//!   dependencies beyond the pre-existing weak-card lifecycle test.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};

use super::DomainCoordinator;
use super::hooks_and_toasts::sanitize_toast_text;
use super::scroll_math::{compute_centered_pill_x, compute_settled_scroll_y};
use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::runtime::ActiveThemeConfig;

type ScrollYCase = (f64, f64, f64, f64);
type PillXCase = (f64, f64, f64, f64, f64);
type CopyPair = (&'static str, &'static str);

/// Mirrors private `MAX_TOAST_CHARS` in `hooks_and_toasts.rs`.
const MAX_TOAST_CHARS: usize = 240;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_CONTROL_NON_ASCII_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const ASCII_WHITESPACE_SAMPLES: [char; 6] = [' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r'];

const fn is_strictly_sorted(chars: &[char]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if (chars[i - 1] as u32) >= (chars[i] as u32) {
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
    assert!(!text.is_empty(), "localized copy must not be empty ({loc:?})");
    assert_eq!(
        text,
        text.trim(),
        "localized copy has outer whitespace ({loc:?}): {text:?}"
    );
    assert_no_control_or_bidi(text);
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language purity violation ({loc:?}): {text:?}"
    );
}

#[test]
fn coordinator_constants_satisfy_compile_time_invariants() {
    const { assert!(MAX_TOAST_CHARS == 240) };
    const { assert!(MAX_TOAST_CHARS >= 80 && MAX_TOAST_CHARS <= 512) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(is_strictly_sorted(&ALL_17_BIDI_CHARS)) };
    const { assert!(ALL_18_NON_CONTROL_NON_ASCII_WS.len() == 18) };
    const { assert!(is_strictly_sorted(&ALL_18_NON_CONTROL_NON_ASCII_WS)) };
    const { assert!(UiLocale::ALL.len() == 2) };
    const { assert!(StudioTab::ALL.len() == 11) };
}

#[test]
fn sanitize_toast_text_collapses_whitespace_before_control_and_strips_bidi() {
    assert_eq!(
        sanitize_toast_text("  Saved\r\n\tconfig\u{00A0}\u{2003}ok  "),
        "Saved config ok"
    );
    assert_eq!(
        sanitize_toast_text("bad\u{202E}name\u{0007}\u{2066}x\u{2069}\u{061C}\u{FEFF}!"),
        "badnamex!"
    );
    assert_eq!(sanitize_toast_text("Loading  …"), "Loading…");
    assert_eq!(
        sanitize_toast_text("当前设备未检测到对应硬件，该模块已自动隐藏"),
        "当前设备未检测到对应硬件，该模块已自动隐藏"
    );
    assert_eq!(
        sanitize_toast_text("Hardware not detected on this machine; section hidden."),
        "Hardware not detected on this machine; section hidden."
    );
    assert_eq!(sanitize_toast_text("\r\n\t\u{200E}\u{202E}"), "");
}

#[test]
fn sanitize_toast_text_strips_all_17_bidi_c0_c1_and_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi {ch:?}");
        assert_eq!(sanitize_toast_text(&format!("Saved{ch}ok")), "Savedok");
    }

    // Neighbor code points outside the canonical 17 Bidi/invisible set must not false-positive.
    for safe in [
        'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
    }

    for ws in ASCII_WHITESPACE_SAMPLES {
        let input = format!("{ws}Applied{ws}{ws}preset{ws}");
        assert_eq!(
            sanitize_toast_text(&input),
            "Applied preset",
            "ASCII whitespace {ws:?} did not collapse cleanly"
        );
    }

    for ws in ALL_18_NON_CONTROL_NON_ASCII_WS {
        assert!(ws.is_whitespace(), "expected whitespace for {ws:?}");
        assert!(!ws.is_ascii(), "expected non-ASCII for {ws:?}");
        assert!(!ws.is_control(), "expected non-control for {ws:?}");
        assert!(!is_bidi_or_invisible_format(ws), "unexpected bidi {ws:?}");
        let input = format!("{ws}Applied{ws}{ws}preset{ws}");
        assert_eq!(
            sanitize_toast_text(&input),
            "Applied preset",
            "non-ASCII whitespace {ws:?} did not collapse cleanly"
        );
    }

    // All 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F).
    let mut control_count = 0_usize;
    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_CHARS);
    invisible_only.extend(ASCII_WHITESPACE_SAMPLES);
    invisible_only.extend(ALL_18_NON_CONTROL_NON_ASCII_WS);
    for code in (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
    {
        control_count += 1;
        let ch = char::from_u32(code).expect("valid C0/DEL/C1 scalar");
        invisible_only.push(ch);
        let input = format!("Msg{ch}End");
        let expected = if ch.is_whitespace() {
            "Msg End"
        } else {
            "MsgEnd"
        };
        assert_eq!(
            sanitize_toast_text(&input),
            expected,
            "control U+{code:04X} handled incorrectly"
        );
    }
    assert_eq!(control_count, 65);

    assert_eq!(sanitize_toast_text(""), "");
    assert_eq!(sanitize_toast_text("  …"), "…");
    assert_eq!(sanitize_toast_text("   \t\u{3000}…"), "…");
    assert_eq!(sanitize_toast_text("…   …"), "……");
    assert_eq!(sanitize_toast_text(&invisible_only), "");

    let hostile = format!("{invisible_only}Saved{invisible_only}ok{invisible_only}");
    let once = sanitize_toast_text(&hostile);
    assert_eq!(once, "Saved ok");
    assert_eq!(sanitize_toast_text(&once), once);
}

#[test]
fn sanitize_toast_text_enforces_exact_max_chars_and_scalar_bounds() {
    let exact_minus_one = "A".repeat(MAX_TOAST_CHARS - 1);
    let exact = "A".repeat(MAX_TOAST_CHARS);
    let over = "A".repeat(MAX_TOAST_CHARS + 1);

    assert_eq!(sanitize_toast_text(&exact_minus_one), exact_minus_one);
    assert_eq!(sanitize_toast_text(&exact), exact);

    // Trailing whitespace or stripped Bidi/controls after exact cap must not truncate.
    assert_eq!(sanitize_toast_text(&format!("{exact}   \t\r\n")), exact);
    assert_eq!(sanitize_toast_text(&format!("{exact}\u{202E}\u{0007}")), exact);

    // Overflow replaces the last scalar so the result remains <= MAX_TOAST_CHARS.
    let cut = sanitize_toast_text(&over);
    assert_eq!(cut.chars().count(), MAX_TOAST_CHARS);
    assert!(cut.ends_with('…'));

    // Space + next char crossing the cap trims trailing space before appending ellipsis.
    let space_edge = format!("{exact_minus_one} b");
    let space_edge_cut = sanitize_toast_text(&space_edge);
    assert_eq!(space_edge_cut.chars().count(), MAX_TOAST_CHARS);
    assert!(space_edge_cut.ends_with('…'));
    assert!(!space_edge_cut.ends_with(" …"));

    // Non-ASCII WS run + next char crossing the cap trims cleanly before ellipsis.
    let ws_edge_cut = sanitize_toast_text(&format!("{exact_minus_one}  \u{3000}b"));
    assert_eq!(ws_edge_cut.chars().count(), MAX_TOAST_CHARS);
    assert!(ws_edge_cut.ends_with('…'));
    assert!(!ws_edge_cut.ends_with(" …"));

    // Literal '…' after spaces at exact cap truncates one char to stay within MAX_TOAST_CHARS.
    let exact_then_ellipsis = sanitize_toast_text(&format!("{exact}  …"));
    assert_eq!(exact_then_ellipsis.chars().count(), MAX_TOAST_CHARS);
    assert!(exact_then_ellipsis.ends_with('…'));
    assert!(!exact_then_ellipsis.ends_with(" …"));

    // Bidi between exact_minus_one and overflowing char still triggers truncation.
    let bidi_edge = sanitize_toast_text(&format!("{exact_minus_one}\u{200B}bc"));
    assert_eq!(bidi_edge.chars().count(), MAX_TOAST_CHARS);
    assert!(bidi_edge.ends_with('…'));

    // Collapsed run + next char fitting exactly at MAX_TOAST_CHARS must not truncate.
    let fit_with_space = format!("{}   b", "A".repeat(MAX_TOAST_CHARS - 2));
    let fitted = sanitize_toast_text(&fit_with_space);
    assert_eq!(fitted.chars().count(), MAX_TOAST_CHARS);
    assert!(fitted.ends_with(" b"));

    // Space immediately before literal '…' at MAX_TOAST_CHARS - 1 drops the space and fits.
    let ellipsis_fit = format!("{exact_minus_one} …");
    let ellipsis_out = sanitize_toast_text(&ellipsis_fit);
    assert_eq!(ellipsis_out.chars().count(), MAX_TOAST_CHARS);
    assert!(ellipsis_out.ends_with('…'));
    assert!(!ellipsis_out.ends_with(" …"));

    // Truncating after a word boundary ending in spaces must not emit " …".
    let word_space_over = format!("{} {} {}", "A".repeat(MAX_TOAST_CHARS - 5), "b", "c".repeat(10));
    let word_cut = sanitize_toast_text(&word_space_over);
    assert!(word_cut.chars().count() <= MAX_TOAST_CHARS);
    assert!(word_cut.ends_with('…'));
    assert!(!word_cut.ends_with(" …"));

    // Multibyte CJK (3 bytes) and emoji (4 bytes) scalars stay valid UTF-8 and bounded.
    for ch in ['字', '🔥'] {
        let long = std::iter::repeat_n(ch, MAX_TOAST_CHARS + 60).collect::<String>();
        let clean = sanitize_toast_text(&long);
        assert_eq!(clean.chars().count(), MAX_TOAST_CHARS);
        assert!(clean.ends_with('…'));
        assert_no_control_or_bidi(&clean);
    }
}

#[test]
fn scroll_math_handles_oversized_pill_and_zero_viewport() {
    assert_eq!(compute_settled_scroll_y(-20.0, 800.0, 400.0), 0.0);
    assert_eq!(compute_settled_scroll_y(16.0, 800.0, 400.0), 0.0);
    assert_eq!(compute_centered_pill_x(120.0, 450.0, 900.0, 400.0), 120.0);
    assert_eq!(compute_centered_pill_x(700.0, 450.0, 900.0, 400.0), 500.0);
    assert_eq!(compute_centered_pill_x(100.0, 80.0, 500.0, 0.0), 0.0);
    assert_eq!(compute_settled_scroll_y(f64::NAN, 800.0, 400.0), 0.0);
    assert_eq!(compute_settled_scroll_y(100.0, f64::MAX, -f64::MAX), 0.0);
    assert_eq!(compute_centered_pill_x(100.0, f64::NAN, 900.0, 400.0), 0.0);
    assert_eq!(compute_centered_pill_x(100.0, 80.0, f64::MAX, -f64::MAX), 0.0);
}

#[test]
fn scroll_y_math_covers_offsets_bounds_non_finite_and_monotonicity() {
    const CASES: &[ScrollYCase] = &[
        (0.0, 0.0, 0.0, 0.0),
        (100.0, 400.0, 400.0, 0.0),
        (100.0, 300.0, 400.0, 0.0),
        (-0.0, 800.0, 400.0, 0.0),
        (15.5, 800.0, 400.0, 0.0),
        (16.0, 800.0, 400.0, 0.0),
        (16.5, 800.0, 400.0, 0.5),
        (216.0, 800.0, 400.0, 200.0),
        (416.0, 800.0, 400.0, 400.0),
        (900.0, 800.0, 400.0, 400.0),
        (-f64::MAX, 800.0, 400.0, 0.0),
        (f64::MAX, 800.0, 400.0, 400.0),
        (f64::MIN_POSITIVE, 800.0, 400.0, 0.0),
        (f64::INFINITY, 800.0, 400.0, 0.0),
        (f64::NEG_INFINITY, 800.0, 400.0, 0.0),
        (100.0, f64::NAN, 400.0, 0.0),
        (100.0, f64::INFINITY, 400.0, 0.0),
        (100.0, 800.0, f64::NAN, 0.0),
        (100.0, 800.0, f64::NEG_INFINITY, 0.0),
        (200.0, 800.0, 0.0, 0.0),
        (200.0, 800.0, -10.0, 0.0),
        (200.0, 800.0, -f64::MIN_POSITIVE, 0.0),
    ];

    for &(card_y, upper, page_size, expected) in CASES {
        assert_eq!(
            compute_settled_scroll_y(card_y, upper, page_size),
            expected,
            "card_y={card_y} upper={upper} page_size={page_size}"
        );
    }

    let mut prev = 0.0;
    for y in (-50..=1000).step_by(25) {
        let settled = compute_settled_scroll_y(f64::from(y), 800.0, 400.0);
        assert!(settled.is_finite());
        assert!((0.0..=400.0).contains(&settled));
        assert!(settled >= prev);
        prev = settled;
    }
}

#[test]
fn centered_pill_x_math_covers_centering_oversized_non_finite_and_monotonicity() {
    const CASES: &[PillXCase] = &[
        (100.0, 80.0, 900.0, -10.0, 0.0),
        (100.0, 80.0, 400.0, 400.0, 0.0),
        (100.0, 80.0, 300.0, 400.0, 0.0),
        (0.0, 100.0, 900.0, 400.0, 0.0),
        (100.0, 100.0, 900.0, 400.0, 0.0),
        (400.0, 100.0, 900.0, 400.0, 250.0),
        (800.0, 100.0, 900.0, 400.0, 500.0),
        (-50.0, 400.0, 900.0, 400.0, 0.0),
        (200.0, 400.0, 900.0, 400.0, 200.0),
        (600.0, 600.0, 900.0, 400.0, 500.0),
        (100.0, -10.0, 900.0, 400.0, 0.0),
        (400.0, -10.0, 900.0, 400.0, 0.0),
        (400.0, -f64::MIN_POSITIVE, 900.0, 400.0, 0.0),
        (400.0, 0.0, 900.0, 400.0, 200.0),
        (f64::MAX, 100.0, 900.0, 400.0, 500.0),
        (-f64::MAX, 100.0, 900.0, 400.0, 0.0),
        (f64::NAN, 100.0, 900.0, 400.0, 0.0),
        (f64::INFINITY, 100.0, 900.0, 400.0, 0.0),
        (100.0, f64::INFINITY, 900.0, 400.0, 0.0),
        (100.0, 100.0, f64::NAN, 400.0, 0.0),
        (100.0, 100.0, f64::INFINITY, 400.0, 0.0),
        (100.0, 100.0, 900.0, f64::NAN, 0.0),
        (100.0, 100.0, 900.0, f64::INFINITY, 0.0),
    ];

    for &(pill_left, pill_w, upper, page_size, expected) in CASES {
        assert_eq!(
            compute_centered_pill_x(pill_left, pill_w, upper, page_size),
            expected,
            "left={pill_left} w={pill_w} upper={upper} page={page_size}"
        );
    }

    let mut prev = 0.0;
    for left in (-100..=1000).step_by(25) {
        let x = compute_centered_pill_x(f64::from(left), 120.0, 900.0, 400.0);
        assert!(x.is_finite());
        assert!((0.0..=500.0).contains(&x));
        assert!(x >= prev);
        prev = x;
    }
}

#[test]
fn coordinator_static_toast_copy_passes_single_language_purity() {
    const TOAST_COPY: &[CopyPair] = &[(
        "当前设备未检测到对应硬件，该模块已自动隐藏",
        "Hardware not detected on this machine; section hidden.",
    )];

    for &(zh, en) in TOAST_COPY {
        for loc in UiLocale::ALL {
            let localized = tr(loc, zh, en);
            assert_clean_single_language(loc, localized);
            assert_eq!(sanitize_toast_text(localized), localized);
        }
    }
}

#[test]
fn coordinator_weak_cards_reentrant_theme_listener_and_source_cleanup() {
    crate::run_on_adw_test_thread(|| {
        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(toast_overlay, overlay_host, StudioTab::Home);
        let scroller = gtk4::ScrolledWindow::new();

        // Weak card registration must not keep dropped widgets alive.
        {
            let ephemeral = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            coord.set_building_tab(Some(StudioTab::Home));
            coord.register_card("ephemeral-card", &scroller, &ephemeral);
            assert!(coord.has_card("ephemeral-card"));
            assert_eq!(coord.registered_card_ids(), vec!["ephemeral-card"]);
        }
        assert!(!coord.has_card("ephemeral-card"));
        assert!(coord.registered_card_ids().is_empty());

        // Live card schedules scroll & flash sources which are cancelled on supersede and prune.
        let live_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        live_card.add_css_class("nd-domain-card");
        scroller.set_child(Some(&live_card));
        coord.set_building_tab(Some(StudioTab::Appearance));
        coord.register_card("live-card", &scroller, &live_card);
        coord.scroll_and_flash_card("live-card");
        assert_eq!(coord.scroll_sources.borrow().len(), 3);
        assert_eq!(coord.flash_sources.borrow().len(), 1);
        coord.scroll_and_flash_card("live-card");
        assert_eq!(coord.scroll_sources.borrow().len(), 3);
        assert_eq!(coord.flash_sources.borrow().len(), 1);

        // Pruning one tab must leave unrelated tabs' cards and hydration callbacks intact.
        let other_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let kept_hydrated = Rc::new(Cell::new(0_u32));
        let kept_hydrated_c = Rc::clone(&kept_hydrated);
        let dropped_hydrated = Rc::new(Cell::new(0_u32));
        let dropped_hydrated_c = Rc::clone(&dropped_hydrated);
        coord.set_building_tab(Some(StudioTab::Home));
        coord.register_card("home-card", &scroller, &other_card);
        coord.on_hydrated_once(move || kept_hydrated_c.set(kept_hydrated_c.get() + 1));
        coord.set_building_tab(Some(StudioTab::Appearance));
        coord.on_hydrated_once(move || dropped_hydrated_c.set(dropped_hydrated_c.get() + 1));

        coord.prune_tab(StudioTab::Appearance);
        assert!(!coord.has_card("live-card"));
        assert!(coord.has_card("home-card"));
        assert!(coord.flash_sources.borrow().is_empty());

        coord.fire_hydrated_callbacks();
        assert_eq!(kept_hydrated.get(), 1);
        assert_eq!(dropped_hydrated.get(), 0);

        // Re-registering a card without a sub-tab route clears any prior stale route.
        let sw_hit = Rc::new(Cell::new(0_u32));
        let sw_hit_c = Rc::clone(&sw_hit);
        let sw_fn: super::SubtabSwitchFn = Rc::new(move |_| sw_hit_c.set(sw_hit_c.get() + 1));
        coord.register_card_in_subtab("live-card", &sw_fn, "tab-a", &scroller, &live_card);
        coord.reveal_card_subtab_silent("live-card");
        assert_eq!(sw_hit.get(), 1);
        coord.register_card("live-card", &scroller, &live_card);
        coord.reveal_card_subtab_silent("live-card");
        assert_eq!(sw_hit.get(), 1);

        // Re-entrant theme listener may register a new listener and clear without RefCell panic.
        let inner_fired = Rc::new(Cell::new(0_u32));
        let inner_fired_c = Rc::clone(&inner_fired);
        let coord_c = coord.clone();
        coord.on_theme_changed(move |_| {
            let count = Rc::clone(&inner_fired_c);
            coord_c.on_theme_changed(move |_| {
                count.set(count.get() + 1);
            });
        });
        let cfg = ActiveThemeConfig::from_files(
            &niridesk_sys::UserDesktopState::default(),
            &niridesk_sys::AppearanceConfigFile::default(),
            &niridesk_sys::LanguageConfigFile::default(),
            1.0,
        );
        coord.notify_theme_changed(&cfg);
        assert_eq!(inner_fired.get(), 0);
        coord.notify_theme_changed(&cfg);
        assert_eq!(inner_fired.get(), 1);

        // Generation increments monotonically across repeated rebuild clears.
        let gen0 = coord.generation();
        coord.clear_for_rebuild();
        let gen1 = coord.generation();
        coord.clear_for_rebuild();
        let gen2 = coord.generation();
        assert_eq!(gen1, gen0.wrapping_add(1));
        assert_eq!(gen2, gen1.wrapping_add(1));
        assert!(coord.scroll_sources.borrow().is_empty());
        assert!(coord.flash_sources.borrow().is_empty());
    });
}
