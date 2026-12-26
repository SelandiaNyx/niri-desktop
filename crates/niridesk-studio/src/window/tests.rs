//! Pure-Rust unit tests for `niridesk_studio::window` (window geometry invariants, rail layout,
//! digit shortcuts, `NavHistory` bounds/eviction, Bidi/control chrome sanitization, and
//! EN/ZH single-language copy purity).
//!
//! - **What this file owns**: Display-free verification of `window` facade exports,
//!   `nav_history`, `ctrl_k_jump::tab_for_digit_shortcut`, and `window_build::sanitize_niri_version_input`.
//! - **Does NOT own**: Live GTK widget rendering tests or `ctrl_k_jump` overlay internals.
//! - **Constraints**: Zero GTK display initialization, zero `env::set_var`, zero hardcoded host paths.

use std::collections::HashSet;

use niridesk_design::{ColorMode, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};

use super::ctrl_k_jump::tab_for_digit_shortcut;
use super::nav_history::{
    MAX_NAV_HISTORY, NAV_LAYOUT, NavEntry, NavGroup, NavHistory, format_back_button_tooltip,
    format_ipc_status_line, format_niri_version_badge, format_window_title, hdr_mode_icon_name,
    hdr_mode_tip, nav_badge_tone_class,
};
use super::window_build::sanitize_niri_version_input;
use super::*;
use crate::domains::sanitize::is_bidi_or_invisible_format;

type DigitShortcutCase = (gdk4::Key, gdk4::Key, StudioTab, &'static str);
type ToneExpect = (StudioTab, &'static str);
type ViewportClampCase = (i32, i32, i32, i32);
type BadgeSanitizeCase = (&'static str, &'static str, &'static str);
type IpcStatusCase = (bool, Option<u32>, &'static str, &'static str);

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
fn window_constants_and_layout_satisfy_compile_time_invariants() {
    const { assert!(STUDIO_WINDOW_WIDTH == 1280) };
    const { assert!(STUDIO_WINDOW_HEIGHT == 840) };
    const { assert!(STUDIO_MIN_WIDTH == 960) };
    const { assert!(STUDIO_MIN_HEIGHT == 640) };
    const { assert!(LEFT_RAIL_WIDTH == 240) };
    const { assert!(STUDIO_MIN_WIDTH < STUDIO_WINDOW_WIDTH) };
    const { assert!(STUDIO_MIN_HEIGHT < STUDIO_WINDOW_HEIGHT) };
    const { assert!(STUDIO_MIN_WIDTH - LEFT_RAIL_WIDTH >= 720) };
    const { assert!(STUDIO_WINDOW_WIDTH - LEFT_RAIL_WIDTH >= 1024) };
    const { assert!(NAV_LAYOUT.len() == 14) };
    const { assert!(MAX_NAV_HISTORY == 32) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(UNICODE_WHITESPACE_SAMPLES.len() == 14) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(StudioTab::ALL.len() == 11) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn window_geometry_invariants_fit_common_arch_laptop_and_desktop_viewports() {
    // Mirrors the adaptive clamp formula in `nav_history::compute_adaptive_window_size`.
    let cases: [ViewportClampCase; 6] = [
        (1280, 720, STUDIO_MIN_WIDTH, STUDIO_MIN_HEIGHT),
        (1366, 768, STUDIO_MIN_WIDTH, STUDIO_MIN_HEIGHT),
        (1600, 900, 1120, 720),
        (1920, 1080, STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT),
        (2560, 1440, STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT),
        (3840, 2160, STUDIO_WINDOW_WIDTH, STUDIO_WINDOW_HEIGHT),
    ];
    for (mon_w, mon_h, exp_w, exp_h) in cases {
        let clamped_w = ((f64::from(mon_w) * 0.70).round() as i32)
            .clamp(STUDIO_MIN_WIDTH, STUDIO_WINDOW_WIDTH);
        let clamped_h = ((f64::from(mon_h) * 0.80).round() as i32)
            .clamp(STUDIO_MIN_HEIGHT, STUDIO_WINDOW_HEIGHT);
        assert_eq!((clamped_w, clamped_h), (exp_w, exp_h), "mon={mon_w}x{mon_h}");
        assert!(clamped_w <= mon_w && clamped_h <= mon_h);
        assert!(clamped_w - LEFT_RAIL_WIDTH >= 720);
    }
}

#[test]
fn digit_shortcuts_map_all_ten_studio_domains() {
    let cases: [DigitShortcutCase; 10] = [
        (gdk4::Key::_1, gdk4::Key::KP_1, StudioTab::Appearance, "Ctrl+1"),
        (gdk4::Key::_2, gdk4::Key::KP_2, StudioTab::Wallpapers, "Ctrl+2"),
        (gdk4::Key::_3, gdk4::Key::KP_3, StudioTab::DisplayInput, "Ctrl+3"),
        (gdk4::Key::_4, gdk4::Key::KP_4, StudioTab::AudioCapture, "Ctrl+4"),
        (gdk4::Key::_5, gdk4::Key::KP_5, StudioTab::NetworkRemote, "Ctrl+5"),
        (gdk4::Key::_6, gdk4::Key::KP_6, StudioTab::PerformanceGaming, "Ctrl+6"),
        (gdk4::Key::_7, gdk4::Key::KP_7, StudioTab::StorageServices, "Ctrl+7"),
        (gdk4::Key::_8, gdk4::Key::KP_8, StudioTab::PackagesSecurity, "Ctrl+8"),
        (gdk4::Key::_9, gdk4::Key::KP_9, StudioTab::NotificationsKeybinds, "Ctrl+9"),
        (gdk4::Key::_0, gdk4::Key::KP_0, StudioTab::ConfigsAudit, "Ctrl+0"),
    ];
    for (top, kp, tab, label) in cases {
        assert_eq!(tab_for_digit_shortcut(top), Some(tab));
        assert_eq!(tab_for_digit_shortcut(kp), Some(tab));
        assert_eq!(tab_shortcut_label(tab), label);
    }
    assert_eq!(tab_shortcut_label(StudioTab::Home), "Alt+Home");
    for unmapped in [
        gdk4::Key::a,
        gdk4::Key::k,
        gdk4::Key::Home,
        gdk4::Key::KP_Home,
        gdk4::Key::Escape,
        gdk4::Key::F1,
    ] {
        assert_eq!(tab_for_digit_shortcut(unmapped), None);
    }
}

#[test]
fn grouped_nav_layout_lists_every_page_exactly_once_with_home_first() {
    assert_eq!(NAV_LAYOUT[0], NavEntry::Page(StudioTab::Home));

    let mut seen_shortcuts = HashSet::new();
    let expected_tones: [ToneExpect; 11] = [
        (StudioTab::Home, "tone-accent"),
        (StudioTab::Appearance, "tone-accent"),
        (StudioTab::Wallpapers, "tone-accent"),
        (StudioTab::DisplayInput, "tone-sky"),
        (StudioTab::NetworkRemote, "tone-sky"),
        (StudioTab::AudioCapture, "tone-mint"),
        (StudioTab::NotificationsKeybinds, "tone-mint"),
        (StudioTab::PerformanceGaming, "tone-peach"),
        (StudioTab::StorageServices, "tone-peach"),
        (StudioTab::PackagesSecurity, "tone-mauve"),
        (StudioTab::ConfigsAudit, "tone-mauve"),
    ];
    for (tab, expected_tone) in expected_tones {
        assert_eq!(nav_badge_tone_class(tab), expected_tone, "{tab:?}");
    }

    for tab in StudioTab::ALL {
        let hits = NAV_LAYOUT
            .iter()
            .filter(|e| **e == NavEntry::Page(tab))
            .count();
        assert_eq!(hits, 1, "{tab:?} must appear exactly once in the rail");
        assert_eq!(domain_descriptor(tab).tab, tab);
        assert!(
            seen_shortcuts.insert(tab_shortcut_label(tab)),
            "duplicate shortcut label for {tab:?}"
        );
        for loc in UiLocale::ALL {
            let tip = match loc {
                UiLocale::ZhCn => format!(
                    "{}（快捷键 {}）",
                    domain_descriptor(tab).title(loc),
                    tab_shortcut_label(tab)
                ),
                UiLocale::EnUs => format!(
                    "{} ({})",
                    domain_descriptor(tab).title(loc),
                    tab_shortcut_label(tab)
                ),
            };
            assert_clean_single_language(loc, &tip);
        }
    }

    let headers: Vec<NavGroup> = NAV_LAYOUT
        .iter()
        .filter_map(|e| match e {
            NavEntry::Header(g) => Some(*g),
            NavEntry::Page(_) => None,
        })
        .collect();
    assert_eq!(
        headers,
        vec![NavGroup::Everyday, NavGroup::ConnectPerf, NavGroup::System]
    );
    for g in headers {
        for loc in UiLocale::ALL {
            assert_clean_single_language(loc, g.title(loc));
        }
    }

    // Verify exact section membership sizes: Everyday(4), ConnectPerf(2), System(4).
    let mut group_counts = [0_usize; 3];
    let mut active_group: Option<usize> = None;
    for entry in NAV_LAYOUT {
        match entry {
            NavEntry::Header(NavGroup::Everyday) => active_group = Some(0),
            NavEntry::Header(NavGroup::ConnectPerf) => active_group = Some(1),
            NavEntry::Header(NavGroup::System) => active_group = Some(2),
            NavEntry::Page(_) => {
                if let Some(idx) = active_group {
                    group_counts[idx] += 1;
                }
            }
        }
    }
    assert_eq!(group_counts, [4, 2, 4]);

    // No header may sit directly after another header or at the very end.
    for pair in NAV_LAYOUT.windows(2) {
        assert!(!matches!(pair, [NavEntry::Header(_), NavEntry::Header(_)]));
    }
    assert!(matches!(NAV_LAYOUT[NAV_LAYOUT.len() - 1], NavEntry::Page(_)));
}

#[test]
fn nav_history_tracks_back_forward_dedups_bounds_and_formats_single_language_tips() {
    let mut h = NavHistory::new(StudioTab::Home);
    assert!(!h.can_go_back());
    assert!(!h.can_go_forward());
    assert_eq!(h.len(), 1);
    assert_eq!(h.back_target(), None);

    // Consecutive identical pushes deduplicate cleanly.
    h.push(StudioTab::Home, None);
    assert_eq!(h.len(), 1);

    h.push(StudioTab::ConfigsAudit, Some("pacnew-resolver".into()));
    h.push(StudioTab::ConfigsAudit, Some("pacnew-resolver".into()));
    assert_eq!(h.len(), 2);
    assert!(h.can_go_back());
    assert!(!h.can_go_forward());
    assert_eq!(
        h.back_target().map(|l| (l.tab, l.card_id.as_deref())),
        Some((StudioTab::Home, None))
    );

    let prev = h.go_back().expect("must return to Home");
    assert_eq!(prev.tab, StudioTab::Home);
    assert_eq!(prev.card_id, None);
    assert!(!h.can_go_back());
    assert!(h.can_go_forward());

    // Replay guard ignores pushes during Back/Forward transitions.
    h.replaying = true;
    h.push(StudioTab::Appearance, None);
    h.replaying = false;
    assert_eq!(h.len(), 2);

    let fwd = h.go_forward().expect("must step forward to pacnew-resolver");
    assert_eq!(fwd.tab, StudioTab::ConfigsAudit);
    assert_eq!(fwd.card_id.as_deref(), Some("pacnew-resolver"));

    // Navigating to a new page after going back truncates stale forward tail.
    let _ = h.go_back();
    h.push(StudioTab::PerformanceGaming, Some("perf-device-tree".into()));
    assert!(!h.can_go_forward());
    assert_eq!(h.len(), 2);

    // Bounded capacity <= MAX_NAV_HISTORY (32)
    for i in 0..48 {
        let tab = StudioTab::ALL[i % StudioTab::ALL.len()];
        h.push(tab, Some(format!("card-{i}")));
    }
    assert_eq!(h.len(), MAX_NAV_HISTORY);

    // Back button tooltips pass strict single-language validation for all 11 tabs.
    for loc in UiLocale::ALL {
        assert_clean_single_language(loc, &format_back_button_tooltip(None, loc));
        for tab in StudioTab::ALL {
            assert_clean_single_language(loc, &format_back_button_tooltip(Some(tab), loc));
        }
    }
}

#[test]
fn nav_history_handles_deep_fifo_eviction_card_id_anchors_and_tail_truncation() {
    let mut h = NavHistory::new(StudioTab::Home);

    // Distinct card anchors on the same tab must NOT deduplicate.
    h.push(StudioTab::Home, Some("hero-card".into()));
    h.push(StudioTab::Home, Some("quick-toggles".into()));
    h.push(StudioTab::Home, Some("quick-toggles".into()));
    assert_eq!(h.len(), 3);

    // Stepping back beyond start / forward beyond end is idempotent and returns None.
    assert!(h.go_forward().is_none());
    assert_eq!(h.go_back().and_then(|l| l.card_id).as_deref(), Some("hero-card"));
    h.replace_current(StudioTab::Appearance, Some("theme-presets".into()));
    assert_eq!(h.len(), 3, "replace_current must preserve length and forward tail");
    assert!(h.can_go_back());
    assert!(h.can_go_forward());
    assert_eq!(h.go_forward().and_then(|l| l.card_id).as_deref(), Some("quick-toggles"));
    assert_eq!(
        h.back_target().map(|l| (l.tab, l.card_id.as_deref())),
        Some((StudioTab::Appearance, Some("theme-presets")))
    );
    let back1 = h.go_back().expect("middle entry exists");
    assert_eq!((back1.tab, back1.card_id.as_deref()), (StudioTab::Appearance, Some("theme-presets")));
    let back0 = h.go_back().expect("initial entry exists");
    assert_eq!((back0.tab, back0.card_id.as_deref()), (StudioTab::Home, None));
    assert!(h.go_back().is_none());
    assert!(h.go_back().is_none());

    // Push 64 unique entries: FIFO eviction keeps exact newest MAX_NAV_HISTORY entries.
    let total = 64_usize;
    let mut evicted = NavHistory::new(StudioTab::Home);
    for i in 0..total {
        let tab = StudioTab::ALL[i % StudioTab::ALL.len()];
        evicted.push(tab, Some(format!("anchor-{i}")));
    }
    assert_eq!(evicted.len(), MAX_NAV_HISTORY);
    assert!(!evicted.can_go_forward());

    let mut walked = Vec::new();
    while let Some(loc) = evicted.go_back() {
        walked.push(loc);
    }
    assert_eq!(walked.len(), MAX_NAV_HISTORY - 1);
    let oldest = walked.last().expect("oldest retained entry");
    let expected_oldest_idx = total - MAX_NAV_HISTORY;
    assert_eq!(oldest.tab, StudioTab::ALL[expected_oldest_idx % StudioTab::ALL.len()]);
    assert_eq!(oldest.card_id.as_deref(), Some(format!("anchor-{expected_oldest_idx}").as_str()));
}

#[test]
fn window_chrome_sanitization_strips_17_bidi_c0_c1_unicode_ws_and_bounds_badge() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_niri_version_input(&ch.to_string()), "");
        assert_eq!(
            sanitize_niri_version_input(&format!("25{ch}02")),
            "2502",
            "bidi {ch:?}"
        );
        assert_eq!(
            sanitize_niri_version_input(&format!("25 {ch}02")),
            "25 02",
            "spaced bidi {ch:?}"
        );
    }

    let mut control_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        control_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "25 02"
        } else {
            "2502"
        };
        assert_eq!(
            sanitize_niri_version_input(&format!("25{ch}02")),
            expected,
            "control {ch:?}"
        );
    }
    assert_eq!(control_count, 65);

    for ws in UNICODE_WHITESPACE_SAMPLES {
        assert_eq!(
            sanitize_niri_version_input(&format!("{ws}25.02{ws}(git){ws}")),
            "25.02 (git)",
            "ws {ws:?}"
        );
    }

    let badge_cases: [BadgeSanitizeCase; 6] = [
        ("", "Niri Wayland", "Niri Wayland"),
        ("  \r\n\t\x07\u{202E}\u{FEFF} ", "Niri Wayland", "Niri Wayland"),
        ("\u{202E}25.02\r\nspoofed\t\u{200F}", "Niri 25.02", "Niri 25.02"),
        ("v0.1.10-rc.1+abc123", "Niri Wayland", "Niri v0.1.10-rc.1+abc123"),
        ("中文版本", "Niri 中文版本", "Niri Wayland"),
        ("  25.08  (deadbeef)  ", "Niri 25.08", "Niri 25.08"),
    ];
    for (raw, exp_zh, exp_en) in badge_cases {
        let cleaned = sanitize_niri_version_input(raw);
        assert_eq!(sanitize_niri_version_input(&cleaned), cleaned, "not idempotent: {raw:?}");
        assert!(cleaned.chars().count() <= 64);
        assert_no_control_or_bidi(&cleaned);

        let zh = format_niri_version_badge(Some(&cleaned), UiLocale::ZhCn);
        let en = format_niri_version_badge(Some(&cleaned), UiLocale::EnUs);
        assert_eq!(zh, exp_zh, "zh raw={raw:?}");
        assert_eq!(en, exp_en, "en raw={raw:?}");
        assert_clean_single_language(UiLocale::ZhCn, &zh);
        assert_clean_single_language(UiLocale::EnUs, &en);
    }

    // Overlong multibyte scalars stay strictly bounded to <= 64 chars.
    let over_cjk = "测试版本".repeat(30);
    let cleaned_cjk = sanitize_niri_version_input(&over_cjk);
    assert!(cleaned_cjk.chars().count() <= 64);
    assert_no_control_or_bidi(&cleaned_cjk);
    assert_eq!(
        format_niri_version_badge(None, UiLocale::ZhCn),
        "Niri Wayland"
    );
    assert_eq!(
        format_niri_version_badge(None, UiLocale::EnUs),
        "Niri Wayland"
    );
}

#[test]
fn window_chrome_titles_status_lines_and_mode_controls_stay_pure_single_language() {
    for loc in UiLocale::ALL {
        assert_clean_single_language(loc, format_window_title(loc));
        for mode in [ColorMode::Dark, ColorMode::Light] {
            assert_clean_single_language(loc, hdr_mode_tip(mode, loc));
            assert!(hdr_mode_icon_name(mode).ends_with("-symbolic"));
        }
    }
    assert_ne!(
        hdr_mode_icon_name(ColorMode::Dark),
        hdr_mode_icon_name(ColorMode::Light)
    );

    let status_cases: [IpcStatusCase; 5] = [
        (false, None, "直连系统模式", "Direct System Mode"),
        (false, Some(4242), "直连系统模式", "Direct System Mode"),
        (true, None, "桌面守护在线 · PID 0", "Daemon Online · PID 0"),
        (true, Some(1), "桌面守护在线 · PID 1", "Daemon Online · PID 1"),
        (
            true,
            Some(u32::MAX),
            "桌面守护在线 · PID 4294967295",
            "Daemon Online · PID 4294967295",
        ),
    ];
    for (online, pid, exp_zh, exp_en) in status_cases {
        let zh = format_ipc_status_line(online, pid, UiLocale::ZhCn);
        let en = format_ipc_status_line(online, pid, UiLocale::EnUs);
        assert_eq!(zh, exp_zh);
        assert_eq!(en, exp_en);
        assert_clean_single_language(UiLocale::ZhCn, &zh);
        assert_clean_single_language(UiLocale::EnUs, &en);
    }
}
