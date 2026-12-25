//! Unit tests for `niridesk_design::i18n::allowlist` domain slicing and table invariants.
//!
//! Guards compile-time concatenation order, uniqueness, forbidden meta-phrase hygiene, and
//! exclusion of directional English prose words from the `zh_CN` proper-noun allowlist.

use std::collections::HashSet;

use super::desktop_stack::DESKTOP_STACK_PROPER_NOUNS;
use super::ecosystem_tools::ECOSYSTEM_TOOL_PROPER_NOUNS;
use super::hardware_formats::HARDWARE_FORMAT_BRAND_PROPER_NOUNS;
use super::system_keycaps::SYSTEM_KEYCAP_PROPER_NOUNS;
use super::{ALLOWED_ZH_LATIN_PROPER_NOUNS, FORBIDDEN_META_ASCII_LOWER, FORBIDDEN_META_CJK};

#[test]
fn combined_allowlist_preserves_exact_group_concatenation_order() {
    let mut expected = Vec::new();
    for group in [
        DESKTOP_STACK_PROPER_NOUNS,
        ECOSYSTEM_TOOL_PROPER_NOUNS,
        HARDWARE_FORMAT_BRAND_PROPER_NOUNS,
        SYSTEM_KEYCAP_PROPER_NOUNS,
    ] {
        assert!(!group.is_empty(), "every allowlist domain slice must be non-empty");
        expected.extend_from_slice(group);
    }

    assert_eq!(ALLOWED_ZH_LATIN_PROPER_NOUNS, expected.as_slice());
}

#[test]
fn allowlist_entries_are_trimmed_non_empty_and_exact_unique() {
    let mut seen = HashSet::with_capacity(ALLOWED_ZH_LATIN_PROPER_NOUNS.len());
    for &entry in ALLOWED_ZH_LATIN_PROPER_NOUNS {
        assert!(!entry.is_empty(), "allowlist must not contain empty entries");
        assert_eq!(
            entry.trim(),
            entry,
            "allowlist entry must not have surrounding whitespace: {entry:?}"
        );
        assert!(
            seen.insert(entry),
            "duplicate exact allowlist entry found: {entry:?}"
        );
    }
}

#[test]
fn forbidden_meta_tables_are_lowercase_and_disjoint_from_allowlist() {
    assert!(!FORBIDDEN_META_CJK.is_empty());
    assert!(!FORBIDDEN_META_ASCII_LOWER.is_empty());

    for &phrase in FORBIDDEN_META_CJK {
        assert!(!phrase.is_empty());
    }
    for &phrase in FORBIDDEN_META_ASCII_LOWER {
        assert!(!phrase.is_empty());
        assert_eq!(
            phrase.to_ascii_lowercase(),
            phrase,
            "ASCII forbidden meta phrase must be stored lowercase: {phrase:?}"
        );
        assert!(
            !ALLOWED_ZH_LATIN_PROPER_NOUNS
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(phrase)),
            "forbidden meta phrase must not be allowed: {phrase:?}"
        );
    }
}

#[test]
fn directional_words_stay_excluded_and_domain_markers_present() {
    for excluded in ["Left", "Right", "Up", "Down"] {
        assert!(
            !ALLOWED_ZH_LATIN_PROPER_NOUNS
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(excluded)),
            "directional prose word must stay excluded: {excluded:?}"
        );
    }

    assert!(DESKTOP_STACK_PROPER_NOUNS.contains(&"Wi-Fi"));
    assert!(DESKTOP_STACK_PROPER_NOUNS.contains(&"PipeWire"));
    assert!(DESKTOP_STACK_PROPER_NOUNS.contains(&"Fcitx5"));
    assert!(ECOSYSTEM_TOOL_PROPER_NOUNS.contains(&"Alacritty"));
    assert!(ECOSYSTEM_TOOL_PROPER_NOUNS.contains(&"Passkeys"));
    assert!(ECOSYSTEM_TOOL_PROPER_NOUNS.contains(&"MangoHud"));
    assert!(HARDWARE_FORMAT_BRAND_PROPER_NOUNS.contains(&"VRR"));
    assert!(HARDWARE_FORMAT_BRAND_PROPER_NOUNS.contains(&"OKLab"));
    assert!(HARDWARE_FORMAT_BRAND_PROPER_NOUNS.contains(&"NiriDesk"));
    assert!(SYSTEM_KEYCAP_PROPER_NOUNS.contains(&"systemd-oomd"));
    assert!(SYSTEM_KEYCAP_PROPER_NOUNS.contains(&"MB/s"));
    assert!(SYSTEM_KEYCAP_PROPER_NOUNS.contains(&"Mod"));
    assert!(SYSTEM_KEYCAP_PROPER_NOUNS.contains(&"Print"));
}
