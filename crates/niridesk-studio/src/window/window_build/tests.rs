//! Unit tests for `window_build` chrome sanitization, badge/status formatting, geometry bounds,
//! archetype classes, rail descriptors, and `NavHistory` invariants.
//!
//! - **Owns**: Headless pure-Rust unit tests covering `window_build::sanitize` and the
//!   `window::nav_history` / `style::archetype_css_class` helpers consumed by `window_build`
//!   (no GTK display server required).
//! - **Does NOT own**: Widget-level layout tests or `tab_for_digit_shortcut` tests in
//!   `window::tests`.

use std::collections::HashSet;

use niridesk_design::{ColorMode, CornerProfile, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};

use super::sanitize::sanitize_niri_version_input;
use crate::style::archetype_css_class;
use crate::window::nav_history::{
    LEFT_RAIL_WIDTH, MAX_NAV_HISTORY, NavHistory, STUDIO_MIN_HEIGHT, STUDIO_MIN_WIDTH,
    STUDIO_WINDOW_HEIGHT, STUDIO_WINDOW_WIDTH, domain_descriptor, format_ipc_status_line,
    format_niri_version_badge, format_window_title, hdr_mode_icon_name, hdr_mode_tip,
    nav_badge_tone_class, tab_shortcut_label,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

#[test]
fn sanitize_niri_version_collapses_whitespace_and_strips_bidi_before_control() {
    // Line breaks, tabs, NBSP, and ideographic space must collapse to a single ASCII space
    // BEFORE control stripping so adjacent tokens never fuse together.
    let hostile = "  \u{202E}0.1.10\r\n\t\u{00A0}\u{3000}(abc\x07\x1b123)\u{200F}\u{2066}\u{FEFF}\u{061C}  ";
    let clean = sanitize_niri_version_input(hostile);
    assert_eq!(clean, "0.1.10 (abc123)");

    // Pure control/Bidi input collapses to empty string.
    assert_eq!(
        sanitize_niri_version_input("\r\n\t\u{202E}\u{2069}\x00\x07\u{200B}"),
        ""
    );

    // Ordinary version strings remain untouched.
    assert_eq!(sanitize_niri_version_input("0.1.10 (deadbeef)"), "0.1.10 (deadbeef)");
}

#[test]
fn format_niri_version_badge_after_sanitize_stays_single_language_and_clean() {
    let hostile = "\u{202E}\x1b0.1.10\r\nspoofed\t\u{200E}";
    let cleaned = sanitize_niri_version_input(hostile);
    for loc in UiLocale::ALL {
        let badge = format_niri_version_badge(Some(&cleaned), loc);
        assert_eq!(badge, "Niri 0.1.10");
        assert!(!badge.chars().any(char::is_control));
        assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));

        // Empty-after-sanitize input gracefully falls back to the neutral Wayland badge.
        let fallback_src = sanitize_niri_version_input("\u{202E}\r\n\x07");
        let fallback = format_niri_version_badge(Some(&fallback_src), loc);
        assert_eq!(fallback, "Niri Wayland");
        assert_eq!(validate_single_language_copy(loc, &fallback), Ok(()));
    }
}

#[test]
fn sanitize_niri_version_strips_all_17_canonical_bidi_chars() {
    for ch in ALL_17_BIDI {
        let embedded = format!("0.1{ch}10");
        assert_eq!(sanitize_niri_version_input(&embedded), "0.110", "embedded {ch:?}");

        let spaced = format!("0.1 {ch}10");
        assert_eq!(sanitize_niri_version_input(&spaced), "0.1 10", "spaced {ch:?}");

        let solo = ch.to_string();
        assert_eq!(sanitize_niri_version_input(&solo), "", "solo {ch:?}");
    }
}

#[test]
fn sanitize_niri_version_handles_c0_c1_controls_and_unicode_spaces() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let sample = format!("25{ch}02");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "25 02"
        } else {
            "2502"
        };
        assert_eq!(sanitize_niri_version_input(&sample), expected, "control {ch:?}");
    }
    assert_eq!(seen, 65);

    assert_eq!(
        sanitize_niri_version_input("\u{00A0}\u{2003}niri\u{2028}25.02\u{2029}\u{3000}(abc)\u{00A0}"),
        "niri 25.02 (abc)"
    );
    // ESC is stripped while printable bytes remain, yielding zero control characters.
    let ansi = sanitize_niri_version_input("\x1b[31m0.1.10\x1b[0m");
    assert_eq!(ansi, "[31m0.1.10[0m");
    assert!(!ansi.chars().any(char::is_control));
}

#[test]
fn sanitize_niri_version_enforces_64_char_bound_with_multibyte_scalars() {
    let exact_64 = "v".repeat(64);
    assert_eq!(sanitize_niri_version_input(&exact_64), exact_64);

    // Leading/trailing stripped characters must not consume the 64-scalar budget.
    let padded_64 = format!("  \u{202E}\x07{exact_64}\u{200F}\r\n ");
    assert_eq!(sanitize_niri_version_input(&padded_64), exact_64);

    let over_65 = "v".repeat(65);
    let truncated = sanitize_niri_version_input(&over_65);
    assert_eq!(truncated.chars().count(), 64);
    assert!(truncated.ends_with('…'));
    assert_eq!(truncated, format!("{}…", "v".repeat(63)));

    // Truncating right across a word boundary drops trailing space before `'…'`.
    let word_boundary = format!("{} bc", "a".repeat(62));
    let wb_out = sanitize_niri_version_input(&word_boundary);
    assert_eq!(wb_out, format!("{}…", "a".repeat(62)));
    assert!(!wb_out.ends_with(" …"));

    // Multibyte CJK and 4-byte emoji truncate cleanly by scalar count without UTF-8 panic.
    let cjk_exact = "版".repeat(64);
    assert_eq!(sanitize_niri_version_input(&cjk_exact), cjk_exact);
    let cjk_over = "版".repeat(70);
    let cjk_trunc = sanitize_niri_version_input(&cjk_over);
    assert_eq!(cjk_trunc.chars().count(), 64);
    assert!(cjk_trunc.ends_with('…'));

    let emoji_over = "🦀".repeat(66);
    let emoji_trunc = sanitize_niri_version_input(&emoji_over);
    assert_eq!(emoji_trunc.chars().count(), 64);
    assert!(emoji_trunc.ends_with('…'));
}

#[test]
fn format_niri_version_badge_handles_none_blank_tokens_and_locale_fallback() {
    for loc in UiLocale::ALL {
        assert_eq!(format_niri_version_badge(None, loc), "Niri Wayland");
        assert_eq!(format_niri_version_badge(Some(""), loc), "Niri Wayland");
        assert_eq!(format_niri_version_badge(Some("   \t\r\n  "), loc), "Niri Wayland");

        // Leading whitespace is skipped and only the first token is kept.
        assert_eq!(format_niri_version_badge(Some("   25.02 (abcdef) extra"), loc), "Niri 25.02");

        // Newline-separated versions collapse before tokenizing so tokens never fuse.
        let separated = sanitize_niri_version_input("25.02\n25.99");
        assert_eq!(separated, "25.02 25.99");
        assert_eq!(format_niri_version_badge(Some(&separated), loc), "Niri 25.02");

        // Overlong first token after sanitization remains bounded and control-free.
        let long_tok = sanitize_niri_version_input(&"9".repeat(90));
        let long_badge = format_niri_version_badge(Some(&long_tok), loc);
        assert_eq!(long_badge.chars().count(), "Niri ".len() + 64);
        assert!(long_badge.ends_with('…'));
        assert!(!long_badge.chars().any(char::is_control));
    }

    // Alphabetic pre-release tags pass `en_US`, while `zh_CN` strict single-language gating
    // safely falls back to "Niri Wayland".
    let tag = sanitize_niri_version_input("v0.1.10-rc.1+git.deadbeef");
    let en_tag = format_niri_version_badge(Some(&tag), UiLocale::EnUs);
    assert_eq!(en_tag, "Niri v0.1.10-rc.1+git.deadbeef");
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en_tag), Ok(()));
    assert_eq!(
        format_niri_version_badge(Some(&tag), UiLocale::ZhCn),
        "Niri Wayland"
    );

    // CJK text rejected by `en_US` single-language validation falls back to "Niri Wayland".
    let cjk_clean = sanitize_niri_version_input("测试版本");
    assert_eq!(format_niri_version_badge(Some(&cjk_clean), UiLocale::EnUs), "Niri Wayland");
}

#[test]
fn format_window_title_and_header_mode_controls_stay_single_language() {
    for loc in UiLocale::ALL {
        let title = format_window_title(loc);
        assert!(title.contains("NiriDesk Studio"));
        assert!(!title.chars().any(char::is_control));
        assert_eq!(validate_single_language_copy(loc, title), Ok(()));

        let dark_tip = hdr_mode_tip(ColorMode::Dark, loc);
        let light_tip = hdr_mode_tip(ColorMode::Light, loc);
        assert_ne!(dark_tip, light_tip);
        assert!(!dark_tip.is_empty() && !light_tip.is_empty());
        assert_eq!(validate_single_language_copy(loc, dark_tip), Ok(()));
        assert_eq!(validate_single_language_copy(loc, light_tip), Ok(()));
    }

    let dark_icon = hdr_mode_icon_name(ColorMode::Dark);
    let light_icon = hdr_mode_icon_name(ColorMode::Light);
    assert_ne!(dark_icon, light_icon);
    assert_eq!(dark_icon, "weather-clear-symbolic");
    assert_eq!(light_icon, "weather-clear-night-symbolic");
}

#[test]
fn format_ipc_status_line_online_offline_and_pid_edges() {
    for loc in UiLocale::ALL {
        let online_pid = format_ipc_status_line(true, Some(4242), loc);
        assert!(online_pid.contains("4242"));
        assert!(!online_pid.chars().any(char::is_control));
        assert_eq!(validate_single_language_copy(loc, &online_pid), Ok(()));

        let online_none = format_ipc_status_line(true, None, loc);
        assert!(online_none.contains("PID 0"));
        assert_eq!(validate_single_language_copy(loc, &online_none), Ok(()));

        let online_max = format_ipc_status_line(true, Some(u32::MAX), loc);
        assert!(online_max.contains(&u32::MAX.to_string()));
        assert_eq!(validate_single_language_copy(loc, &online_max), Ok(()));

        let offline_with_pid = format_ipc_status_line(false, Some(1234), loc);
        let offline_none = format_ipc_status_line(false, None, loc);
        assert_eq!(offline_with_pid, offline_none);
        assert!(!offline_none.contains("1234"));
        assert_ne!(offline_none, online_none);
        assert_eq!(validate_single_language_copy(loc, &offline_none), Ok(()));
    }
}

#[test]
fn window_chrome_dimensions_reserve_room_for_rail_and_content() {
    assert_eq!(LEFT_RAIL_WIDTH, 240);
    assert_eq!(STUDIO_MIN_WIDTH, 960);
    assert_eq!(STUDIO_MIN_HEIGHT, 640);
    assert_eq!(STUDIO_WINDOW_WIDTH, 1280);
    assert_eq!(STUDIO_WINDOW_HEIGHT, 840);

    const {
        assert!(STUDIO_MIN_WIDTH <= STUDIO_WINDOW_WIDTH);
        assert!(STUDIO_MIN_HEIGHT <= STUDIO_WINDOW_HEIGHT);
        assert!(LEFT_RAIL_WIDTH > 0 && LEFT_RAIL_WIDTH < STUDIO_MIN_WIDTH);
        // Default window leaves ample width (> 728px domain min-width budget) after the rail.
        assert!(STUDIO_WINDOW_WIDTH - LEFT_RAIL_WIDTH >= 728);
        assert!(STUDIO_MIN_WIDTH - LEFT_RAIL_WIDTH >= 720);
    }
}

#[test]
fn archetype_css_classes_are_unique_non_empty_and_prefixed() {
    let profiles = [
        CornerProfile::ArchitecturalCrisp,
        CornerProfile::SoftTactile,
        CornerProfile::TechnicalChamfer,
    ];
    let mut seen = HashSet::new();
    for profile in profiles {
        let cls = archetype_css_class(profile);
        assert!(cls.starts_with("archetype-"), "unexpected class {cls:?}");
        assert!(
            cls.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
        assert!(seen.insert(cls), "duplicate archetype CSS class {cls:?}");
    }
    assert_eq!(seen.len(), 3);
}

#[test]
fn nav_badge_tones_shortcuts_and_descriptors_cover_all_tabs() {
    let valid_tones = [
        "tone-accent",
        "tone-sky",
        "tone-mint",
        "tone-peach",
        "tone-mauve",
    ];
    let mut used_tones = HashSet::new();
    let mut used_shortcuts = HashSet::new();

    for tab in StudioTab::ALL {
        let tone = nav_badge_tone_class(tab);
        assert!(valid_tones.contains(&tone), "unknown tone {tone:?} for {tab:?}");
        used_tones.insert(tone);

        let shortcut = tab_shortcut_label(tab);
        assert!(!shortcut.is_empty());
        assert!(
            used_shortcuts.insert(shortcut),
            "duplicate shortcut {shortcut:?} for {tab:?}"
        );

        let desc = domain_descriptor(tab);
        assert_eq!(desc.tab, tab);
        for loc in UiLocale::ALL {
            assert!(!desc.title(loc).is_empty());
            assert!(!desc.subtitle(loc).is_empty());
            assert_eq!(validate_single_language_copy(loc, desc.title(loc)), Ok(()));
            assert_eq!(validate_single_language_copy(loc, desc.subtitle(loc)), Ok(()));
        }
    }

    assert_eq!(used_tones.len(), valid_tones.len());
    assert_eq!(used_shortcuts.len(), StudioTab::ALL.len());
    assert_eq!(tab_shortcut_label(StudioTab::Home), "Alt+Home");
    assert_eq!(tab_shortcut_label(StudioTab::ConfigsAudit), "Ctrl+0");
}

#[test]
fn nav_history_boundary_navigation_and_back_target_tracking() {
    let mut h = NavHistory::new(StudioTab::Home);
    assert_eq!(h.back_target(), None);
    assert_eq!(h.go_back(), None);
    assert_eq!(h.go_forward(), None);
    assert_eq!(h.len(), 1);

    h.push(StudioTab::Appearance, Some("theme-preset".into()));
    h.push(StudioTab::DisplayInput, None);
    assert_eq!(h.len(), 3);
    assert_eq!(
        h.back_target().map(|loc| (loc.tab, loc.card_id.as_deref())),
        Some((StudioTab::Appearance, Some("theme-preset")))
    );

    let b1 = h.go_back().expect("step back to Appearance");
    assert_eq!((b1.tab, b1.card_id.as_deref()), (StudioTab::Appearance, Some("theme-preset")));
    assert_eq!(
        h.back_target().map(|loc| (loc.tab, loc.card_id.as_deref())),
        Some((StudioTab::Home, None))
    );

    let b2 = h.go_back().expect("step back to Home");
    assert_eq!((b2.tab, b2.card_id), (StudioTab::Home, None));
    assert_eq!(h.back_target(), None);
    // Repeated go_back at start stays pinned without losing forward history.
    assert_eq!(h.go_back(), None);
    assert!(h.can_go_forward());

    assert_eq!(h.go_forward().map(|l| l.tab), Some(StudioTab::Appearance));
    assert_eq!(h.go_forward().map(|l| l.tab), Some(StudioTab::DisplayInput));
    assert_eq!(h.go_forward(), None);
    assert!(!h.can_go_forward());
    assert!(h.can_go_back());
}

#[test]
fn nav_history_dedup_distinguishes_card_id_anchors_on_same_tab() {
    let mut h = NavHistory::new(StudioTab::Appearance);
    h.push(StudioTab::Appearance, None);
    assert_eq!(h.len(), 1);

    h.push(StudioTab::Appearance, Some("card-a".into()));
    assert_eq!(h.len(), 2);

    h.push(StudioTab::Appearance, Some("card-a".into()));
    assert_eq!(h.len(), 2);

    h.push(StudioTab::Appearance, Some("card-b".into()));
    assert_eq!(h.len(), 3);

    h.push(StudioTab::Appearance, None);
    assert_eq!(h.len(), 4);

    assert_eq!(h.go_back().and_then(|l| l.card_id), Some("card-b".into()));
    assert_eq!(h.go_back().and_then(|l| l.card_id), Some("card-a".into()));
    assert_eq!(h.go_back().and_then(|l| l.card_id), None);
    assert_eq!(h.go_back(), None);
}

#[test]
fn nav_history_replace_current_updates_active_slot_without_growing_or_truncating() {
    let mut h = NavHistory::new(StudioTab::Home);
    h.replace_current(StudioTab::ConfigsAudit, Some("audit-card".into()));
    assert_eq!(h.len(), 1);
    assert!(!h.can_go_back());
    assert!(!h.can_go_forward());

    h.push(StudioTab::Appearance, None);
    h.push(StudioTab::NetworkRemote, Some("wifi".into()));
    assert_eq!(h.go_back().map(|l| l.tab), Some(StudioTab::Appearance));

    // Replacing a middle cursor entry preserves both back and forward neighbors.
    h.replaying = true;
    h.replace_current(StudioTab::DisplayInput, Some("hdr-mode".into()));
    h.replaying = false;
    assert_eq!(h.len(), 3);
    assert!(h.can_go_back());
    assert!(h.can_go_forward());

    let prev = h.go_back().expect("back to seeded initial entry");
    assert_eq!(
        (prev.tab, prev.card_id.as_deref()),
        (StudioTab::ConfigsAudit, Some("audit-card"))
    );
    let mid = h.go_forward().expect("forward to replaced middle entry");
    assert_eq!(
        (mid.tab, mid.card_id.as_deref()),
        (StudioTab::DisplayInput, Some("hdr-mode"))
    );
    let tail = h.go_forward().expect("forward to preserved tail");
    assert_eq!(
        (tail.tab, tail.card_id.as_deref()),
        (StudioTab::NetworkRemote, Some("wifi"))
    );
}

#[test]
fn nav_history_evicts_oldest_entries_fifo_beyond_max_capacity() {
    let mut h = NavHistory::new(StudioTab::Home);
    let total_pushes = MAX_NAV_HISTORY + 10;
    for i in 1..=total_pushes {
        let tab = StudioTab::ALL[i % StudioTab::ALL.len()];
        h.push(tab, Some(format!("item-{i}")));
    }

    assert_eq!(h.len(), MAX_NAV_HISTORY);
    assert!(!h.can_go_forward());

    let mut walked = Vec::with_capacity(MAX_NAV_HISTORY - 1);
    while let Some(prev) = h.go_back() {
        walked.push(prev.card_id);
    }
    assert_eq!(walked.len(), MAX_NAV_HISTORY - 1);
    // Most recent back target is `item-{total_pushes - 1}`, oldest retained is `item-11`.
    let newest_back = format!("item-{}", total_pushes - 1);
    let oldest_retained = format!("item-{}", total_pushes - MAX_NAV_HISTORY + 1);
    assert_eq!(walked.first().and_then(|o| o.as_deref()), Some(newest_back.as_str()));
    assert_eq!(walked.last().and_then(|o| o.as_deref()), Some(oldest_retained.as_str()));
}

#[test]
fn nav_history_replay_guard_preserves_forward_tail_and_push_truncates_it() {
    let mut h = NavHistory::new(StudioTab::Home);
    h.push(StudioTab::Appearance, None);
    h.push(StudioTab::Wallpapers, None);
    h.push(StudioTab::DisplayInput, None);

    // Move back to Appearance (two steps from tail).
    let _ = h.go_back();
    let _ = h.go_back();

    // During replay, pushes must be ignored and must not discard forward history.
    h.replaying = true;
    h.push(StudioTab::StorageServices, Some("should-ignore".into()));
    h.replaying = false;
    assert_eq!(h.len(), 4);
    assert!(h.can_go_forward());
    assert_eq!(h.go_forward().map(|l| l.tab), Some(StudioTab::Wallpapers));

    // Normal push from middle cursor truncates stale forward tail (`DisplayInput`).
    h.push(StudioTab::AudioCapture, Some("mixer".into()));
    assert!(!h.can_go_forward());
    assert_eq!(h.go_forward(), None);
    assert_eq!(h.len(), 4);
    assert_eq!(h.back_target().map(|l| l.tab), Some(StudioTab::Wallpapers));
}

#[test]
fn sanitize_niri_version_handles_bidi_isolates_combining_marks_and_zwj() {
    // Bidi isolate markers wrap spoofed tokens without fusing adjacent words.
    let isolated = "\u{2066}25.02\u{2069}\u{200D}\u{2067}(main)\u{2069}";
    let cleaned = sanitize_niri_version_input(isolated);
    assert_eq!(cleaned, "25.02(main)");
    assert!(!cleaned.chars().any(char::is_control));

    // Combining diacritical marks are preserved as valid Unicode scalars and counted accurately.
    let combining = format!("{}e\u{0301}", "a".repeat(62));
    assert_eq!(combining.chars().count(), 64);
    assert_eq!(sanitize_niri_version_input(&combining), combining);

    let combining_over = format!("{}e\u{0301}", "a".repeat(63));
    assert_eq!(combining_over.chars().count(), 65);
    let trunc = sanitize_niri_version_input(&combining_over);
    assert_eq!(trunc.chars().count(), 64);
    assert!(trunc.ends_with('…'));
}

#[test]
fn format_niri_version_badge_accepts_numeric_versions_in_both_locales() {
    for raw in ["0.1.10", "25.02", "25.02.1", "\u{202E}  25.02\t(extra)\r\n"] {
        let clean = sanitize_niri_version_input(raw);
        let expected_tok = clean.split_whitespace().next().unwrap_or("Wayland");
        let expected = format!("Niri {expected_tok}");
        for loc in UiLocale::ALL {
            let badge = format_niri_version_badge(Some(&clean), loc);
            assert_eq!(badge, expected, "raw={raw:?}, loc={loc:?}");
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
    }
}

#[test]
fn nav_history_push_from_middle_at_capacity_truncates_forward_without_evicting_oldest() {
    let mut h = NavHistory::new(StudioTab::Home);
    for i in 1..MAX_NAV_HISTORY {
        let tab = StudioTab::ALL[i % StudioTab::ALL.len()];
        h.push(tab, Some(format!("cap-{i}")));
    }
    assert_eq!(h.len(), MAX_NAV_HISTORY);

    // Step back once and push a new item: forward tail is dropped, oldest Home stays intact.
    let dropped = h.go_back().expect("step back from tail");
    let _ = dropped;
    h.push(StudioTab::ConfigsAudit, Some("branch-new".into()));
    assert_eq!(h.len(), MAX_NAV_HISTORY);
    assert!(!h.can_go_forward());

    let mut oldest = None;
    while let Some(prev) = h.go_back() {
        oldest = Some(prev);
    }
    assert_eq!(
        oldest.map(|l| (l.tab, l.card_id)),
        Some((StudioTab::Home, None))
    );
}
