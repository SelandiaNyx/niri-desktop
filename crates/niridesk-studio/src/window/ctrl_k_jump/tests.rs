//! Headless unit tests for `window::ctrl_k_jump` covering whitespace-first bounded Bidi/control
//! sanitization, digit shortcuts, selection/scroll arithmetic, sanitized search ranking, and
//! pure single-language `tr()` copy invariants (no GTK display required).

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::sanitize::{
    MAX_JUMP_BADGE_CHARS, MAX_JUMP_QUERY_CHARS, MAX_JUMP_SUBTITLE_CHARS, MAX_JUMP_TITLE_CHARS,
    sanitize_jump_label, sanitize_query_seed,
};
use super::shortcuts::{
    compute_row_scroll_target, next_selection_index, tab_for_digit_shortcut,
};
use super::view::{
    MAX_JUMP_RESULTS, empty_state_body, empty_state_title, overlay_hint, overlay_placeholder,
    overlay_title, search_sanitized_jumps,
};
use crate::search_jump::{JumpAction, JumpItem, build_jump_catalog};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalar values.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalar values (`!c.is_control() && c.is_whitespace()`,
/// excluding ASCII space `' '`).
const NON_CONTROL_UNICODE_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn canonical_65_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u8..=0x1F {
        out.push(char::from(code));
    }
    out.push(char::from(0x7F_u8));
    for code in 0x80_u8..=0x9F {
        out.push(char::from(code));
    }
    out
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn make_item(
    title: (&str, &str),
    subtitle: (&str, &str),
    badge: (&str, &str),
    keywords: &str,
    tab: StudioTab,
    action: JumpAction,
) -> JumpItem {
    JumpItem {
        title_zh: title.0.to_string(),
        title_en: title.1.to_string(),
        subtitle_zh: subtitle.0.to_string(),
        subtitle_en: subtitle.1.to_string(),
        badge_zh: badge.0.to_string(),
        badge_en: badge.1.to_string(),
        keywords: keywords.to_string(),
        tab,
        action,
    }
}

fn sample_ranking_catalog() -> Vec<JumpItem> {
    vec![
        make_item(
            ("音频", "audio"),
            ("主输出与麦克风音量", "Master output and mic volume"),
            ("声卡", "Sound"),
            "pipewire sink volume",
            StudioTab::AudioCapture,
            JumpAction::NavigateCard {
                tab: StudioTab::AudioCapture,
                card_id: "audio-master",
            },
        ),
        make_item(
            ("音频设备与配置", "audio-devices"),
            ("切换声卡配置文件", "Switch sound card profiles"),
            ("声卡", "Sound"),
            "profile alsa",
            StudioTab::AudioCapture,
            JumpAction::NavigateCard {
                tab: StudioTab::AudioCapture,
                card_id: "audio-devices",
            },
        ),
        make_item(
            ("实时混音", "mixer"),
            ("调节应用 audio 音量", "Adjust per-app audio gain"),
            ("混音", "Mixer"),
            "stream gain",
            StudioTab::AudioCapture,
            JumpAction::NavigateCard {
                tab: StudioTab::AudioCapture,
                card_id: "audio-mixer",
            },
        ),
        make_item(
            ("外观主题", "a---u---d---i---o"),
            ("子序列匹配回归测试", "Subsequence ranking check"),
            ("外观", "Appearance"),
            "theme",
            StudioTab::Appearance,
            JumpAction::NavigateCard {
                tab: StudioTab::Appearance,
                card_id: "appearance-theme",
            },
        ),
        make_item(
            ("音量增大快捷键", "Volume Up Shortcut"),
            ("系统音量调节绑定", "System volume binding"),
            ("音量", "VolUp"),
            "pipewire volume keybind",
            StudioTab::NotificationsKeybinds,
            JumpAction::InspectKeybind {
                chord: "XF86AudioRaiseVolume".to_string(),
            },
        ),
        make_item(
            ("音量控制卡片", "Volume Card"),
            ("全局音量调节面板", "Global volume control card"),
            ("面板", "Panel"),
            "pipewire volume card",
            StudioTab::AudioCapture,
            JumpAction::NavigateCard {
                tab: StudioTab::AudioCapture,
                card_id: "audio-vol",
            },
        ),
    ]
}

#[test]
fn canonical_unicode_sets_and_bounds_invariants() {
    const {
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 18);
        assert!(MAX_JUMP_RESULTS == 14);
        assert!(MAX_JUMP_TITLE_CHARS == 96);
        assert!(MAX_JUMP_SUBTITLE_CHARS == 128);
        assert!(MAX_JUMP_BADGE_CHARS == 40);
        assert!(MAX_JUMP_QUERY_CHARS == 128);
    }
    let bidi_set: HashSet<char> = ALL_17_BIDI_CHARS.into_iter().collect();
    assert_eq!(bidi_set.len(), 17);
    assert!(bidi_set.iter().all(|&c| is_bidi_or_invisible_format(c)));

    let controls = canonical_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|&c| c.is_control()));

    let ws_set: HashSet<char> = NON_CONTROL_UNICODE_WHITESPACE.into_iter().collect();
    assert_eq!(ws_set.len(), 18);
    assert!(
        ws_set
            .iter()
            .all(|&c| !c.is_control() && c.is_whitespace() && c != ' ')
    );
}

#[test]
fn digit_shortcuts_cover_top_row_and_numpad_and_reject_other_keys() {
    let cases = [
        (gdk4::Key::_1, gdk4::Key::KP_1, StudioTab::Appearance),
        (gdk4::Key::_2, gdk4::Key::KP_2, StudioTab::Wallpapers),
        (gdk4::Key::_3, gdk4::Key::KP_3, StudioTab::DisplayInput),
        (gdk4::Key::_4, gdk4::Key::KP_4, StudioTab::AudioCapture),
        (gdk4::Key::_5, gdk4::Key::KP_5, StudioTab::NetworkRemote),
        (
            gdk4::Key::_6,
            gdk4::Key::KP_6,
            StudioTab::PerformanceGaming,
        ),
        (gdk4::Key::_7, gdk4::Key::KP_7, StudioTab::StorageServices),
        (gdk4::Key::_8, gdk4::Key::KP_8, StudioTab::PackagesSecurity),
        (
            gdk4::Key::_9,
            gdk4::Key::KP_9,
            StudioTab::NotificationsKeybinds,
        ),
        (gdk4::Key::_0, gdk4::Key::KP_0, StudioTab::ConfigsAudit),
    ];
    let mut tabs = HashSet::new();
    for (top, kp, expected) in cases {
        assert_eq!(tab_for_digit_shortcut(top), Some(expected));
        assert_eq!(tab_for_digit_shortcut(kp), Some(expected));
        assert!(tabs.insert(expected));
    }
    assert_eq!(tabs.len(), 10);

    for rejected in [
        gdk4::Key::k,
        gdk4::Key::K,
        gdk4::Key::f,
        gdk4::Key::F,
        gdk4::Key::Home,
        gdk4::Key::KP_Home,
        gdk4::Key::End,
        gdk4::Key::Return,
        gdk4::Key::KP_Enter,
        gdk4::Key::Escape,
        gdk4::Key::Left,
        gdk4::Key::Right,
        gdk4::Key::Up,
        gdk4::Key::Down,
        gdk4::Key::exclam,
        gdk4::Key::F1,
        gdk4::Key::F10,
        gdk4::Key::space,
    ] {
        assert_eq!(
            tab_for_digit_shortcut(rejected),
            None,
            "unexpected mapping for {rejected:?}"
        );
    }
}

#[test]
fn sanitize_jump_label_handles_all_17_bidi_65_controls_18_ws_and_bounds() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("Super{ch}K");
        assert_eq!(sanitize_jump_label(&wrapped, 64), "SuperK");
        assert_eq!(sanitize_jump_label(&ch.to_string(), 64), "");
    }
    for ch in canonical_65_controls() {
        let wrapped = format!("A{ch}B");
        let got = sanitize_jump_label(&wrapped, 64);
        assert!(!has_control_or_bidi(&got), "leaked U+{:04X}", ch as u32);
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(got, expected, "control U+{:04X}", ch as u32);
    }
    for ch in NON_CONTROL_UNICODE_WHITESPACE {
        let wrapped = format!("{ch}Open{ch}Menu{ch}");
        assert_eq!(sanitize_jump_label(&wrapped, 64), "Open Menu");
        assert_eq!(sanitize_jump_label(&ch.to_string(), 64), "");
    }

    let dirty = "  \u{202E}Super+K\r\n\t\u{00A0}\u{200B}Open\u{2066}Menu\u{2069}\u{0007}\u{FEFF}\u{061C}  ";
    assert_eq!(sanitize_jump_label(dirty, 64), "Super+K OpenMenu");

    assert_eq!(sanitize_jump_label("abc", 0), "");
    assert_eq!(sanitize_jump_label("abcdef", 1), "…");
    assert_eq!(sanitize_jump_label("a", 1), "a");
    assert_eq!(sanitize_jump_label("alpha beta gamma", 7), "alpha…");

    for cap in [
        MAX_JUMP_BADGE_CHARS,
        MAX_JUMP_TITLE_CHARS,
        MAX_JUMP_SUBTITLE_CHARS,
    ] {
        let long_cjk = "超长标题🎧".repeat(cap);
        let clamped = sanitize_jump_label(&long_cjk, cap);
        assert_eq!(clamped.chars().count(), cap);
        assert!(clamped.ends_with('…'));
        assert!(!has_control_or_bidi(&clamped));
    }
}

#[test]
fn sanitize_query_seed_handles_canonical_sets_utf8_boundaries_and_idempotence() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("pipe{ch}wire");
        assert_eq!(sanitize_query_seed(&wrapped), "pipewire");
        assert_eq!(sanitize_query_seed(&ch.to_string()), "");
    }
    for ch in canonical_65_controls() {
        let wrapped = format!("x{ch}y");
        let got = sanitize_query_seed(&wrapped);
        assert!(!has_control_or_bidi(&got), "leaked U+{:04X}", ch as u32);
        let expected = if ch.is_whitespace() { "x y" } else { "xy" };
        assert_eq!(got, expected, "control U+{:04X}", ch as u32);
    }
    for ch in NON_CONTROL_UNICODE_WHITESPACE {
        let wrapped = format!("{ch}audio{ch}sink{ch}");
        assert_eq!(sanitize_query_seed(&wrapped), "audio sink");
        assert_eq!(sanitize_query_seed(&ch.to_string()), "");
    }

    assert_eq!(sanitize_query_seed("\u{200B} \u{200B}a\u{200B} \u{200B}b"), "a b");

    // Exact cap, cap - 1, cap + 1, and space-at-boundary (no trailing space or ellipsis).
    let exact = "q".repeat(MAX_JUMP_QUERY_CHARS);
    assert_eq!(sanitize_query_seed(&exact), exact);
    let over = "q".repeat(MAX_JUMP_QUERY_CHARS + 50);
    let cleaned = sanitize_query_seed(&over);
    assert_eq!(cleaned.chars().count(), MAX_JUMP_QUERY_CHARS);
    assert!(!cleaned.ends_with('…'));

    let space_edge = format!("{} b", "a".repeat(MAX_JUMP_QUERY_CHARS - 1));
    let trimmed = sanitize_query_seed(&space_edge);
    assert_eq!(trimmed.chars().count(), MAX_JUMP_QUERY_CHARS - 1);
    assert!(!trimmed.ends_with(' '));

    let fit_edge = format!("{} b", "a".repeat(MAX_JUMP_QUERY_CHARS - 2));
    let kept = sanitize_query_seed(&fit_edge);
    assert_eq!(kept.chars().count(), MAX_JUMP_QUERY_CHARS);
    assert!(kept.ends_with(" b"));

    // Multi-byte UTF-8 and emoji scalar boundaries remain valid and idempotent.
    let cjk_emoji = "音频🎧".repeat(80);
    let cjk_clean = sanitize_query_seed(&cjk_emoji);
    assert_eq!(cjk_clean.chars().count(), MAX_JUMP_QUERY_CHARS);
    assert_eq!(sanitize_query_seed(&cjk_clean), cjk_clean);
    assert!(!has_control_or_bidi(&cjk_clean));
}

#[test]
fn selection_and_scroll_helpers_cover_wraparound_overflow_and_oversized_rows() {
    assert_eq!(next_selection_index(0, 0, true), None);
    assert_eq!(next_selection_index(0, 0, false), None);
    assert_eq!(next_selection_index(0, 1, true), Some(0));
    assert_eq!(next_selection_index(0, 1, false), Some(0));
    assert_eq!(next_selection_index(0, 3, true), Some(1));
    assert_eq!(next_selection_index(2, 3, true), Some(0));
    assert_eq!(next_selection_index(0, 3, false), Some(2));
    assert_eq!(next_selection_index(-1, 4, true), Some(1));
    assert_eq!(next_selection_index(-1, 4, false), Some(3));
    assert_eq!(next_selection_index(i32::MIN, 4, true), Some(1));
    assert_eq!(next_selection_index(i32::MIN, 4, false), Some(3));
    assert_eq!(next_selection_index(7, 4, true), Some(0));
    assert_eq!(next_selection_index(i32::MAX, 4, true), Some(0));

    // Non-finite inputs and finite overflow to infinity return None.
    for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(compute_row_scroll_target(bad, 30.0, 0.0, 200.0), None);
        assert_eq!(compute_row_scroll_target(10.0, bad, 0.0, 200.0), None);
        assert_eq!(compute_row_scroll_target(10.0, 30.0, bad, 200.0), None);
        assert_eq!(compute_row_scroll_target(10.0, 30.0, 0.0, bad), None);
    }
    assert_eq!(
        compute_row_scroll_target(f64::MAX, f64::MAX, 0.0, 200.0),
        None
    );
    assert_eq!(
        compute_row_scroll_target(10.0, 30.0, f64::MAX, f64::MAX),
        None
    );

    // Exact boundary fit, scroll up, negative row_top clamp, scroll down, non-positive page_size.
    assert_eq!(compute_row_scroll_target(0.0, 200.0, 0.0, 200.0), None);
    assert_eq!(compute_row_scroll_target(40.0, 30.0, 0.0, 200.0), None);
    assert_eq!(compute_row_scroll_target(10.0, 30.0, 50.0, 200.0), Some(10.0));
    assert_eq!(compute_row_scroll_target(-5.0, 30.0, 50.0, 200.0), Some(0.0));
    assert_eq!(
        compute_row_scroll_target(190.0, 40.0, 0.0, 200.0),
        Some(30.0)
    );
    assert_eq!(compute_row_scroll_target(190.0, 40.0, 0.0, 0.0), None);
    assert_eq!(compute_row_scroll_target(190.0, 40.0, 0.0, -50.0), None);
    assert_eq!(compute_row_scroll_target(10.0, -20.0, 50.0, 200.0), Some(10.0));

    // Oversized row (`row_height > page_size`) keeps row header at viewport top.
    assert_eq!(
        compute_row_scroll_target(100.0, 500.0, 50.0, 200.0),
        Some(100.0)
    );
    assert_eq!(compute_row_scroll_target(100.0, 500.0, 100.0, 200.0), None);
}

#[test]
fn search_sanitized_jumps_strips_bidi_controls_and_preserves_ranking() {
    let catalog = sample_ranking_catalog();

    // Dirty pasted query matches identically to clean query.
    let clean_hits = search_sanitized_jumps(&catalog, "audio");
    let dirty_hits = search_sanitized_jumps(&catalog, "  \u{202E}\u{FEFF}audio\u{200B}\u{0007}  ");
    assert_eq!(clean_hits.len(), 4);
    assert_eq!(dirty_hits.len(), clean_hits.len());
    for (a, b) in clean_hits.iter().zip(dirty_hits.iter()) {
        assert_eq!(a.item.action, b.item.action);
        assert_eq!(a.score, b.score);
    }

    // Ranking order: exact > prefix > substring > subsequence.
    let ids: Vec<&str> = clean_hits
        .iter()
        .filter_map(|h| match h.item.action {
            JumpAction::NavigateCard { card_id, .. } => Some(card_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        vec![
            "audio-master",
            "audio-devices",
            "audio-mixer",
            "appearance-theme",
        ]
    );
    assert!(clean_hits[0].score > clean_hits[1].score);
    assert!(clean_hits[1].score > clean_hits[2].score);
    assert!(clean_hits[2].score > clean_hits[3].score);

    // Multi-token query separated by CR/LF/control whitespace still splits tokens properly.
    let multi = search_sanitized_jumps(&catalog, "pipewire\r\n\u{0085}volume");
    assert_eq!(multi.len(), 3);
    // Static cards receive exact +25 boost over InspectKeybind on equal base match.
    let card_score = multi
        .iter()
        .find(|h| matches!(h.item.action, JumpAction::NavigateCard { card_id: "audio-vol", .. }))
        .map(|h| h.score);
    let keybind_score = multi
        .iter()
        .find(|h| matches!(h.item.action, JumpAction::InspectKeybind { .. }))
        .map(|h| h.score);
    assert_eq!(card_score.zip(keybind_score).map(|(c, k)| c - k), Some(25));

    // Single-character query does not trigger noisy subsequence match on `a---u---d---i---o`.
    let single = search_sanitized_jumps(&catalog, "z");
    assert!(single.is_empty());

    // Bidi/control/whitespace-only query falls back to default curated slice.
    let noise_hits = search_sanitized_jumps(&catalog, "\r\n\t\u{202E}\u{200B}\u{0007}\u{FEFF}");
    assert_eq!(noise_hits.len(), catalog.len());

    // Full real catalog honors `MAX_JUMP_RESULTS` cap and sanitizes every displayed field.
    let full = build_jump_catalog(&[]);
    assert!(full.len() > MAX_JUMP_RESULTS);
    let top = search_sanitized_jumps(&full, "");
    assert_eq!(top.len(), MAX_JUMP_RESULTS);
    for pair in top.windows(2) {
        assert!(pair[0].score >= pair[1].score);
    }
    for hit in &top {
        for loc in UiLocale::ALL {
            for (raw, cap) in [
                (hit.item.title(loc), MAX_JUMP_TITLE_CHARS),
                (hit.item.subtitle(loc), MAX_JUMP_SUBTITLE_CHARS),
                (hit.item.badge(loc), MAX_JUMP_BADGE_CHARS),
            ] {
                let clean = sanitize_jump_label(raw, cap);
                assert!(!has_control_or_bidi(&clean));
                assert!(clean.chars().count() <= cap);
            }
        }
    }

    // Oversized pasted query never panics and returns deterministic results.
    let huge = "x".repeat(MAX_JUMP_QUERY_CHARS + 512);
    assert!(search_sanitized_jumps(&full, &huge).is_empty());
}

#[test]
fn ctrl_k_overlay_copy_passes_strict_single_language_validation() {
    for loc in UiLocale::ALL {
        for text in [
            overlay_title(loc),
            overlay_hint(loc),
            overlay_placeholder(loc),
            empty_state_title(loc),
            empty_state_body(loc),
        ] {
            assert!(!text.is_empty(), "empty copy for {loc}");
            assert!(!has_control_or_bidi(text), "control/bidi in {text:?}");
            assert_eq!(text.trim(), text, "untrimmed copy {text:?}");
            assert!(!text.contains("  "), "double space in {text:?}");
            assert_eq!(
                validate_single_language_copy(loc, text),
                Ok(()),
                "copy {text:?} failed single-language check for {loc}"
            );
        }
    }

    for (zh, en) in [
        (overlay_title(UiLocale::ZhCn), overlay_title(UiLocale::EnUs)),
        (overlay_hint(UiLocale::ZhCn), overlay_hint(UiLocale::EnUs)),
        (
            overlay_placeholder(UiLocale::ZhCn),
            overlay_placeholder(UiLocale::EnUs),
        ),
        (
            empty_state_title(UiLocale::ZhCn),
            empty_state_title(UiLocale::EnUs),
        ),
        (
            empty_state_body(UiLocale::ZhCn),
            empty_state_body(UiLocale::EnUs),
        ),
    ] {
        assert_ne!(zh, en);
        assert!(zh.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)), "zh copy should contain CJK: {zh:?}");
        assert!(!en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)), "en copy must not contain CJK: {en:?}");
    }
}
