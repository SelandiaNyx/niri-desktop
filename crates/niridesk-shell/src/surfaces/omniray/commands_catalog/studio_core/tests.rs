//! Unit tests for `studio_core` compile-time concatenation, domain partitioning, descriptor
//! hygiene, and locale accessors.
//!
//! # Responsibilities
//! - Verifies `STUDIO_SETTINGS_CORE` preserves exact submodule contents field-for-field,
//!   contiguous `Home` + Domains 1..=5 partitioning, and strict exclusion of Domains 6..=10.
//! - Verifies `card_id`, `icon_name`, bilingual copy, `keywords`, `const fn` accessors, and
//!   value trait behavior across all 47 core entries without runtime I/O or display access.
//!
//! # Boundaries
//! - Test-only module compiled under `#[cfg(test)]`; zero host paths, zero `env::set_var`,
//!   and zero GTK display requirements.

use std::collections::HashSet;

use niridesk_design::{contains_cjk, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale, is_valid_studio_card_id};

use super::audio_and_network::ENTRIES_AUDIO_AND_NETWORK;
use super::home_and_appearance::ENTRIES_HOME_AND_APPEARANCE;
use super::wallpapers_and_display::ENTRIES_WALLPAPERS_AND_DISPLAY;
use super::{STUDIO_SETTINGS_CORE, StudioSettingEntry};

type EntrySlice = &'static [StudioSettingEntry];
type DomainRange = (StudioTab, usize, usize);
type LocaleTriple = (&'static str, &'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace scalars (`char::is_whitespace()`).
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const fn is_strictly_ascending_chars<const N: usize>(chars: [char; N]) -> bool {
    let mut i = 1;
    while i < N {
        if (chars[i - 1] as u32) >= (chars[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

fn c0_del_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

const CORE_DOMAIN_RANGES: [DomainRange; 6] = [
    (StudioTab::Home, 0, 6),
    (StudioTab::Appearance, 6, 18),
    (StudioTab::Wallpapers, 18, 24),
    (StudioTab::DisplayInput, 24, 33),
    (StudioTab::AudioCapture, 33, 40),
    (StudioTab::NetworkRemote, 40, 47),
];

const SYSTEM_TABS: [StudioTab; 5] = [
    StudioTab::PerformanceGaming,
    StudioTab::StorageServices,
    StudioTab::PackagesSecurity,
    StudioTab::NotificationsKeybinds,
    StudioTab::ConfigsAudit,
];

const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn entry_locale_triple(entry: &StudioSettingEntry, loc: UiLocale) -> LocaleTriple {
    (entry.title(loc), entry.subtitle(loc), entry.badge(loc))
}

const FIRST_ZH_CONST: LocaleTriple = entry_locale_triple(&STUDIO_SETTINGS_CORE[0], UiLocale::ZhCn);
const FIRST_EN_CONST: LocaleTriple = entry_locale_triple(&STUDIO_SETTINGS_CORE[0], UiLocale::EnUs);
const LAST_ZH_CONST: LocaleTriple = entry_locale_triple(&STUDIO_SETTINGS_CORE[46], UiLocale::ZhCn);
const LAST_EN_CONST: LocaleTriple = entry_locale_triple(&STUDIO_SETTINGS_CORE[46], UiLocale::EnUs);

// Compile-time invariants locking slice lengths, boundaries, and const accessor behavior.
const _: () = {
    assert!(ENTRIES_HOME_AND_APPEARANCE.len() == 18);
    assert!(ENTRIES_WALLPAPERS_AND_DISPLAY.len() == 15);
    assert!(ENTRIES_AUDIO_AND_NETWORK.len() == 14);
    assert!(
        STUDIO_SETTINGS_CORE.len()
            == ENTRIES_HOME_AND_APPEARANCE.len()
                + ENTRIES_WALLPAPERS_AND_DISPLAY.len()
                + ENTRIES_AUDIO_AND_NETWORK.len()
    );
    assert!(STUDIO_SETTINGS_CORE.len() == 47);
    assert!(CORE_DOMAIN_RANGES.len() + SYSTEM_TABS.len() == StudioTab::ALL.len());
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(is_strictly_ascending_chars(ALL_17_BIDI_CHARS));
    assert!(NON_CONTROL_NON_ASCII_WS_18.len() == 18);
    assert!(is_strictly_ascending_chars(NON_CONTROL_NON_ASCII_WS_18));
    assert!(bytes_eq(
        STUDIO_SETTINGS_CORE[0].card_id.as_bytes(),
        b"home-onboarding"
    ));
    assert!(bytes_eq(
        STUDIO_SETTINGS_CORE[46].card_id.as_bytes(),
        b"net-remote"
    ));
    assert!(!FIRST_ZH_CONST.0.is_empty() && !FIRST_ZH_CONST.1.is_empty() && !FIRST_ZH_CONST.2.is_empty());
    assert!(!FIRST_EN_CONST.0.is_empty() && !FIRST_EN_CONST.1.is_empty() && !FIRST_EN_CONST.2.is_empty());
    assert!(!LAST_ZH_CONST.0.is_empty() && !LAST_ZH_CONST.1.is_empty() && !LAST_ZH_CONST.2.is_empty());
    assert!(!LAST_EN_CONST.0.is_empty() && !LAST_EN_CONST.1.is_empty() && !LAST_EN_CONST.2.is_empty());
    assert!(bytes_eq(
        FIRST_ZH_CONST.0.as_bytes(),
        STUDIO_SETTINGS_CORE[0].title_zh.as_bytes()
    ));
    assert!(bytes_eq(
        LAST_EN_CONST.0.as_bytes(),
        STUDIO_SETTINGS_CORE[46].title_en.as_bytes()
    ));
};

fn assert_entry_fields_eq(actual: &StudioSettingEntry, expected: &StudioSettingEntry) {
    assert_eq!(actual.tab, expected.tab);
    assert_eq!(actual.card_id, expected.card_id);
    assert_eq!(actual.icon_name, expected.icon_name);
    assert_eq!(actual.title_zh, expected.title_zh);
    assert_eq!(actual.title_en, expected.title_en);
    assert_eq!(actual.subtitle_zh, expected.subtitle_zh);
    assert_eq!(actual.subtitle_en, expected.subtitle_en);
    assert_eq!(actual.keywords, expected.keywords);
}

fn is_clean_single_line(text: &str) -> bool {
    !text.is_empty()
        && text == text.trim()
        && !text.chars().any(|c| {
            c.is_control()
                || matches!(c, '\r' | '\n' | '\t')
                || ALL_17_BIDI_CHARS.contains(&c)
                || NON_CONTROL_NON_ASCII_WS_18.contains(&c)
        })
}

#[test]
fn clean_single_line_guard_rejects_all_17_bidi_65_controls_and_18_unicode_ws() {
    assert!(!is_clean_single_line(""));
    assert!(!is_clean_single_line(" leading"));
    assert!(!is_clean_single_line("trailing "));
    assert!(is_clean_single_line("Clean Title 123"));

    for ch in ALL_17_BIDI_CHARS {
        assert!(!is_clean_single_line(&format!("a{ch}b")), "bidi {ch:?}");
        assert!(!is_clean_single_line(&ch.to_string()), "solo bidi {ch:?}");
    }

    let mut ctrl_count = 0usize;
    for ch in c0_del_c1_controls() {
        ctrl_count += 1;
        assert!(!is_clean_single_line(&format!("a{ch}b")), "ctrl {ch:?}");
        assert!(!is_clean_single_line(&ch.to_string()), "solo ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);

    for ch in NON_CONTROL_NON_ASCII_WS_18 {
        assert!(ch.is_whitespace() && !ch.is_ascii() && !ch.is_control(), "ws {ch:?}");
        assert!(!is_clean_single_line(&format!("a{ch}b")), "ws {ch:?}");
        assert!(!is_clean_single_line(&format!("{ch}a")), "leading ws {ch:?}");
        assert!(!is_clean_single_line(&format!("a{ch}")), "trailing ws {ch:?}");
    }
}

#[test]
fn studio_core_domain_ranges_are_contiguous_and_system_tabs_distinct() {
    let mut cursor = 0usize;
    for (tab, start, end) in CORE_DOMAIN_RANGES {
        assert_eq!(start, cursor, "gap or overlap before {tab:?}");
        assert!(start < end, "empty range for {tab:?}");
        cursor = end;
    }
    assert_eq!(cursor, STUDIO_SETTINGS_CORE.len());

    let mut sys_seen = HashSet::with_capacity(SYSTEM_TABS.len());
    for tab in SYSTEM_TABS {
        assert!(sys_seen.insert(tab), "duplicate system tab {tab:?}");
    }
}

#[test]
fn studio_core_concat_matches_submodules_field_for_field() {
    let groups: [(EntrySlice, usize); 3] = [
        (ENTRIES_HOME_AND_APPEARANCE, 0),
        (ENTRIES_WALLPAPERS_AND_DISPLAY, ENTRIES_HOME_AND_APPEARANCE.len()),
        (
            ENTRIES_AUDIO_AND_NETWORK,
            ENTRIES_HOME_AND_APPEARANCE.len() + ENTRIES_WALLPAPERS_AND_DISPLAY.len(),
        ),
    ];

    let mut total = 0;
    for (slice, offset) in groups {
        total += slice.len();
        for (idx, expected) in slice.iter().enumerate() {
            assert_entry_fields_eq(&STUDIO_SETTINGS_CORE[offset + idx], expected);
        }
    }
    assert_eq!(total, STUDIO_SETTINGS_CORE.len());

    // Ordering boundary anchors across submodule and domain seams.
    let anchors = [
        (0, "home-onboarding"),
        (5, "home-launchpad"),
        (6, "appearance-preview"),
        (17, "appearance-terminal"),
        (18, "wallpapers-gallery"),
        (23, "wallpapers-smart-policies"),
        (24, "display-canvas"),
        (32, "default-apps-media"),
        (33, "audio-master"),
        (39, "capture-ocr-swatches"),
        (40, "net-wifi"),
        (46, "net-remote"),
    ];
    for (idx, card_id) in anchors {
        assert_eq!(STUDIO_SETTINGS_CORE[idx].card_id, card_id);
    }
}

#[test]
fn studio_core_partitions_tabs_contiguously_and_excludes_system_domains() {
    let mut covered_tabs = Vec::with_capacity(CORE_DOMAIN_RANGES.len());
    for (tab, start, end) in CORE_DOMAIN_RANGES {
        assert!(start < end);
        assert!(end <= STUDIO_SETTINGS_CORE.len());
        covered_tabs.push(tab);
        for (idx, entry) in STUDIO_SETTINGS_CORE.iter().enumerate() {
            let in_range = (start..end).contains(&idx);
            assert_eq!(
                entry.tab == tab,
                in_range,
                "entry[{idx}] ({}) tab={:?} violated contiguous range {start}..{end} for {tab:?}",
                entry.card_id,
                entry.tab
            );
        }
    }

    for sys_tab in SYSTEM_TABS {
        assert!(
            !covered_tabs.contains(&sys_tab),
            "tab {sys_tab:?} listed as both core and system"
        );
        assert!(
            STUDIO_SETTINGS_CORE.iter().all(|e| e.tab != sys_tab),
            "system tab {sys_tab:?} leaked into STUDIO_SETTINGS_CORE"
        );
    }

    // Core + system tab sets partition StudioTab::ALL completely with no overlap.
    for tab in StudioTab::ALL {
        let in_core = covered_tabs.contains(&tab);
        let in_sys = SYSTEM_TABS.contains(&tab);
        assert!(
            in_core ^ in_sys,
            "{tab:?} must belong to exactly one of core/system"
        );
    }
}

#[test]
fn studio_core_card_ids_are_unique_valid_and_strict_ascii_slugs() {
    let mut seen = HashSet::with_capacity(STUDIO_SETTINGS_CORE.len());
    for entry in STUDIO_SETTINGS_CORE {
        let id = entry.card_id;
        assert!(is_valid_studio_card_id(id), "invalid card_id {id:?}");
        assert!(seen.insert(id), "duplicate card_id {id:?}");
        assert_eq!(id, id.trim());
        assert!(!id.starts_with('-') && !id.ends_with('-'));
        assert!(!id.contains("--"), "double hyphen in card_id {id:?}");
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "non-slug char in card_id {id:?}"
        );
    }
}

#[test]
fn studio_core_icon_names_are_valid_symbolic_identifiers() {
    for entry in STUDIO_SETTINGS_CORE {
        let icon = entry.icon_name;
        assert!(
            icon.ends_with("-symbolic"),
            "icon_name {icon:?} for {} missing -symbolic suffix",
            entry.card_id
        );
        assert_eq!(icon, icon.trim());
        assert!(!icon.starts_with('-') && !icon.contains("--"));
        assert!(
            icon.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "invalid char in icon_name {icon:?} for {}",
            entry.card_id
        );
    }
}

#[test]
fn studio_core_entries_preserve_locale_accessors_and_copy_purity() {
    for entry in STUDIO_SETTINGS_CORE {
        assert_eq!(entry.title(UiLocale::ZhCn), entry.title_zh);
        assert_eq!(entry.title(UiLocale::EnUs), entry.title_en);
        assert_eq!(entry.subtitle(UiLocale::ZhCn), entry.subtitle_zh);
        assert_eq!(entry.subtitle(UiLocale::EnUs), entry.subtitle_en);

        assert_ne!(entry.title_zh, entry.title_en, "{}", entry.card_id);
        assert_ne!(entry.subtitle_zh, entry.subtitle_en, "{}", entry.card_id);
        assert_ne!(entry.badge(UiLocale::ZhCn), entry.badge(UiLocale::EnUs), "{}", entry.card_id);
        assert!(contains_cjk(entry.title_zh), "title_zh missing CJK for {}", entry.card_id);
        assert!(contains_cjk(entry.subtitle_zh), "subtitle_zh missing CJK for {}", entry.card_id);
        assert!(!contains_cjk(entry.title_en), "title_en contains CJK for {}", entry.card_id);
        assert!(!contains_cjk(entry.subtitle_en), "subtitle_en contains CJK for {}", entry.card_id);
        assert!(
            entry.title_en.bytes().any(|b| b.is_ascii_alphabetic()),
            "title_en missing ASCII letters for {}",
            entry.card_id
        );

        for loc in UiLocale::ALL {
            let title = entry.title(loc);
            let subtitle = entry.subtitle(loc);
            let badge = entry.badge(loc);

            assert!(is_clean_single_line(title), "dirty title for {} ({loc:?})", entry.card_id);
            assert!(
                is_clean_single_line(subtitle),
                "dirty subtitle for {} ({loc:?})",
                entry.card_id
            );
            assert_eq!(badge, entry.tab.label(loc));
            assert!(is_clean_single_line(badge), "dirty badge for {} ({loc:?})", entry.card_id);
            assert_eq!(
                validate_single_language_copy(loc, title),
                Ok(()),
                "title failed single-language check for {} ({loc:?}): {title:?}",
                entry.card_id
            );
            assert_eq!(
                validate_single_language_copy(loc, subtitle),
                Ok(()),
                "subtitle failed single-language check for {} ({loc:?}): {subtitle:?}",
                entry.card_id
            );
            assert_eq!(
                validate_single_language_copy(loc, badge),
                Ok(()),
                "badge failed single-language check for {} ({loc:?}): {badge:?}",
                entry.card_id
            );
        }
    }
}

#[test]
fn studio_core_keywords_are_clean_bilingual_and_token_unique() {
    for entry in STUDIO_SETTINGS_CORE {
        let kw = entry.keywords;
        assert!(
            is_clean_single_line(kw),
            "dirty keywords for {}: {kw:?}",
            entry.card_id
        );
        assert!(
            !kw.contains("  "),
            "double space in keywords for {}: {kw:?}",
            entry.card_id
        );

        let mut seen_tokens = HashSet::new();
        let mut has_ascii_term = false;
        let mut has_cjk_term = false;
        for tok in kw.split(' ') {
            assert!(!tok.is_empty(), "empty token in keywords for {}", entry.card_id);
            assert!(
                seen_tokens.insert(tok.to_ascii_lowercase()),
                "duplicate keyword token {tok:?} in {}",
                entry.card_id
            );
            if tok.bytes().any(|b| b.is_ascii_alphanumeric()) {
                has_ascii_term = true;
            }
            if contains_cjk(tok) {
                has_cjk_term = true;
            }
        }
        assert!(
            has_ascii_term,
            "keywords missing ASCII search term for {}",
            entry.card_id
        );
        assert!(
            has_cjk_term,
            "keywords missing CJK search term for {}",
            entry.card_id
        );
    }
}

#[test]
fn studio_core_const_accessors_match_runtime_and_value_traits() {
    let first = &STUDIO_SETTINGS_CORE[0];
    let last = &STUDIO_SETTINGS_CORE[46];

    assert_eq!(FIRST_ZH_CONST, entry_locale_triple(first, UiLocale::ZhCn));
    assert_eq!(FIRST_EN_CONST, entry_locale_triple(first, UiLocale::EnUs));
    assert_eq!(LAST_ZH_CONST, entry_locale_triple(last, UiLocale::ZhCn));
    assert_eq!(LAST_EN_CONST, entry_locale_triple(last, UiLocale::EnUs));

    for idx in [0, 24, 46] {
        let original = STUDIO_SETTINGS_CORE[idx];
        let copied = original;
        #[allow(clippy::clone_on_copy)]
        let cloned = original.clone();
        assert_entry_fields_eq(&copied, &original);
        assert_entry_fields_eq(&cloned, &original);
        let dbg = format!("{original:?}");
        assert!(dbg.contains(original.card_id));
        assert!(dbg.contains(original.icon_name));
    }
}

#[test]
fn studio_core_preserves_key_domain_card_mappings() {
    let expected = [
        ("home-onboarding", StudioTab::Home),
        ("home-modes", StudioTab::Home),
        ("appearance-archetypes", StudioTab::Appearance),
        ("appearance-terminal", StudioTab::Appearance),
        ("wallpapers-playlist", StudioTab::Wallpapers),
        ("wallpapers-output-assign", StudioTab::Wallpapers),
        ("display-canvas", StudioTab::DisplayInput),
        ("input-fcitx5", StudioTab::DisplayInput),
        ("audio-input-quantum", StudioTab::AudioCapture),
        ("capture-center", StudioTab::AudioCapture),
        ("net-hosts", StudioTab::NetworkRemote),
        ("net-remote", StudioTab::NetworkRemote),
    ];

    for (card_id, expected_tab) in expected {
        let found = STUDIO_SETTINGS_CORE
            .iter()
            .find(|e| e.card_id == card_id)
            .unwrap_or_else(|| panic!("missing core entry {card_id}"));
        assert_eq!(found.tab, expected_tab, "unexpected tab for {card_id}");
    }
}
