//! Unit tests for `niridesk_design::i18n::allowlist` domain slicing, table invariants, and
//! validator round-trip safety.
//!
//! Guards compile-time concatenation order, uniqueness, mutual slice disjointness, ASCII
//! tokenizer compatibility, forbidden meta-phrase hygiene, and exclusion of directional / prose
//! English words from the `zh_CN` proper-noun allowlist.

use std::collections::HashSet;

use super::super::{CopyViolation, UiLocale, contains_cjk, validate_single_language_copy};
use super::desktop_stack::DESKTOP_STACK_PROPER_NOUNS;
use super::ecosystem_tools::ECOSYSTEM_TOOL_PROPER_NOUNS;
use super::hardware_formats::HARDWARE_FORMAT_BRAND_PROPER_NOUNS;
use super::system_keycaps::SYSTEM_KEYCAP_PROPER_NOUNS;
use super::{ALLOWED_ZH_LATIN_PROPER_NOUNS, FORBIDDEN_META_ASCII_LOWER, FORBIDDEN_META_CJK};

type DomainSlice = (&'static str, &'static [&'static str]);

const DOMAIN_SLICES: [DomainSlice; 4] = [
    ("desktop_stack", DESKTOP_STACK_PROPER_NOUNS),
    ("ecosystem_tools", ECOSYSTEM_TOOL_PROPER_NOUNS),
    ("hardware_formats", HARDWARE_FORMAT_BRAND_PROPER_NOUNS),
    ("system_keycaps", SYSTEM_KEYCAP_PROPER_NOUNS),
];

const fn all_non_empty_ascii(table: &[&str]) -> bool {
    let mut i = 0;
    while i < table.len() {
        let bytes = table[i].as_bytes();
        if bytes.is_empty() {
            return false;
        }
        let mut j = 0;
        while j < bytes.len() {
            if !bytes[j].is_ascii() {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

const fn all_ascii_lowercase(table: &[&str]) -> bool {
    let mut i = 0;
    while i < table.len() {
        let bytes = table[i].as_bytes();
        let mut j = 0;
        while j < bytes.len() {
            if bytes[j].is_ascii_uppercase() {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

const _: () = {
    assert!(!DESKTOP_STACK_PROPER_NOUNS.is_empty());
    assert!(!ECOSYSTEM_TOOL_PROPER_NOUNS.is_empty());
    assert!(!HARDWARE_FORMAT_BRAND_PROPER_NOUNS.is_empty());
    assert!(!SYSTEM_KEYCAP_PROPER_NOUNS.is_empty());
    assert!(
        ALLOWED_ZH_LATIN_PROPER_NOUNS.len()
            == DESKTOP_STACK_PROPER_NOUNS.len()
                + ECOSYSTEM_TOOL_PROPER_NOUNS.len()
                + HARDWARE_FORMAT_BRAND_PROPER_NOUNS.len()
                + SYSTEM_KEYCAP_PROPER_NOUNS.len()
    );
    assert!(all_non_empty_ascii(ALLOWED_ZH_LATIN_PROPER_NOUNS));
    assert!(!FORBIDDEN_META_CJK.is_empty());
    assert!(!FORBIDDEN_META_ASCII_LOWER.is_empty());
    assert!(all_non_empty_ascii(FORBIDDEN_META_ASCII_LOWER));
    assert!(all_ascii_lowercase(FORBIDDEN_META_ASCII_LOWER));
};

#[test]
fn combined_allowlist_preserves_exact_group_concatenation_order() {
    let mut expected = Vec::new();
    for (_, group) in DOMAIN_SLICES {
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
fn domain_slices_are_mutually_disjoint_by_exact_value() {
    for (i, &(name_a, slice_a)) in DOMAIN_SLICES.iter().enumerate() {
        let set_a: HashSet<&str> = slice_a.iter().copied().collect();
        assert_eq!(set_a.len(), slice_a.len(), "internal duplicate in {name_a}");
        for &(name_b, slice_b) in &DOMAIN_SLICES[i + 1..] {
            for &entry in slice_b {
                assert!(
                    !set_a.contains(entry),
                    "entry {entry:?} duplicated across {name_a} and {name_b}"
                );
            }
        }
    }
}

#[test]
fn forbidden_meta_tables_are_lowercase_unique_and_disjoint_from_allowlist() {
    const {
        assert!(FORBIDDEN_META_CJK.len() >= 5);
        assert!(FORBIDDEN_META_ASCII_LOWER.len() >= 12);
    }

    let mut seen_cjk = HashSet::with_capacity(FORBIDDEN_META_CJK.len());
    for &phrase in FORBIDDEN_META_CJK {
        assert!(!phrase.is_empty());
        assert_eq!(phrase.trim(), phrase);
        assert!(contains_cjk(phrase), "expected CJK chars in {phrase:?}");
        assert!(seen_cjk.insert(phrase), "duplicate CJK meta phrase: {phrase:?}");
        for &allowed in ALLOWED_ZH_LATIN_PROPER_NOUNS {
            assert!(
                !allowed.contains(phrase),
                "allowlist entry {allowed:?} contains forbidden CJK phrase {phrase:?}"
            );
        }
    }

    let mut seen_ascii = HashSet::with_capacity(FORBIDDEN_META_ASCII_LOWER.len());
    for &phrase in FORBIDDEN_META_ASCII_LOWER {
        assert!(!phrase.is_empty());
        assert_eq!(phrase.trim(), phrase);
        assert!(!contains_cjk(phrase), "ASCII meta phrase contains CJK: {phrase:?}");
        assert_eq!(
            phrase.to_ascii_lowercase(),
            phrase,
            "ASCII forbidden meta phrase must be stored lowercase: {phrase:?}"
        );
        assert!(seen_ascii.insert(phrase), "duplicate ASCII meta phrase: {phrase:?}");
        for &allowed in ALLOWED_ZH_LATIN_PROPER_NOUNS {
            assert!(
                !allowed.eq_ignore_ascii_case(phrase)
                    && !allowed.to_ascii_lowercase().contains(phrase),
                "allowlist entry {allowed:?} conflicts with forbidden phrase {phrase:?}"
            );
        }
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

#[test]
fn allowlist_entries_are_ascii_alphabetic_and_tokenizer_safe() {
    for &entry in ALLOWED_ZH_LATIN_PROPER_NOUNS {
        assert!(entry.is_ascii(), "non-ASCII allowlist entry: {entry:?}");
        assert!(
            !contains_cjk(entry),
            "allowlist entry must not contain CJK: {entry:?}"
        );
        assert!(
            entry.chars().any(|c| c.is_ascii_alphabetic()),
            "allowlist entry must contain at least one ASCII letter: {entry:?}"
        );
        assert!(
            !entry.chars().any(char::is_whitespace),
            "allowlist entry must not contain internal whitespace: {entry:?}"
        );
        // Must stay intact as a single token in `validator::validate_single_language_copy`.
        for ch in entry.chars() {
            assert!(
                ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '+' | '-' | '/' | '.' | '@' | '#' | ':' | '°'),
                "entry {entry:?} contains tokenizer-splitting char {ch:?}"
            );
        }
        // Must not start or end with punctuation stripped by `is_allowed_zh_latin_token`.
        let edge_trimmed = entry.trim_matches(|c: char| {
            matches!(
                c,
                ',' | '.' | ':' | ';' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\''
            )
        });
        assert_eq!(
            edge_trimmed, entry,
            "entry {entry:?} has leading/trailing validator-trimmed punctuation"
        );
    }
}

#[test]
fn every_allowlist_entry_round_trips_through_zh_and_en_validators() {
    for &entry in ALLOWED_ZH_LATIN_PROPER_NOUNS {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, entry),
            Ok(()),
            "standalone ZhCn validator rejected allowlisted entry {entry:?}"
        );

        let zh = format!("已启用 {entry} 功能");
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh),
            Ok(()),
            "ZhCn validator rejected allowlisted entry {entry:?} in {zh:?}"
        );

        let lower = entry.to_ascii_lowercase();
        let zh_lower = format!("已启用 {lower} 功能");
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh_lower),
            Ok(()),
            "ZhCn validator rejected lowercase allowlisted entry {lower:?}"
        );

        let en = format!("Enabled {entry} feature");
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en),
            Ok(()),
            "EnUs validator rejected allowlisted entry {entry:?}"
        );
    }

    for joined in ["PipeWire/ALSA", "GTK3/GTK4", "VA-API/Vulkan", "SSH/Tailscale"] {
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, joined), Ok(()));
    }
}

#[test]
fn every_forbidden_meta_phrase_is_rejected_in_both_locales_and_cases() {
    for &phrase in FORBIDDEN_META_CJK {
        let zh = format!("当前界面{phrase}说明");
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh),
            Err(CopyViolation::ForbiddenMetaPhrase {
                phrase,
                text: zh.clone(),
            })
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &zh),
            Err(CopyViolation::ForbiddenMetaPhrase {
                phrase,
                text: zh,
            })
        );
    }

    for &phrase in FORBIDDEN_META_ASCII_LOWER {
        for variant in [phrase.to_string(), phrase.to_ascii_uppercase()] {
            let zh = format!("系统状态 {variant} 异常");
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, &zh),
                Err(CopyViolation::ForbiddenMetaPhrase {
                    phrase,
                    text: zh,
                })
            );
            let en = format!("Status {variant} notice");
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &en),
                Err(CopyViolation::ForbiddenMetaPhrase {
                    phrase,
                    text: en,
                })
            );
        }
    }
}

#[test]
fn common_prose_words_rejected_while_keycap_chords_pass() {
    let rejected_prose = [
        "Left", "Right", "Up", "Down", "Top", "Bottom", "North", "South", "Settings", "Theme",
        "System", "Window", "Display", "Enable", "Disable", "Toggle", "Reset", "Apply", "Cancel",
        "Save", "Open", "Close", "Lock", "Unlock", "Password", "Battery", "Volume", "Brightness",
        "Wallpaper", "Workshop", "Audio", "Network", "Update", "Upgrade", "Search", "Filter",
        "Status", "Ready",
    ];
    for word in rejected_prose {
        assert!(
            !ALLOWED_ZH_LATIN_PROPER_NOUNS
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(word)),
            "prose word leaked into allowlist: {word:?}"
        );
        assert!(
            matches!(
                validate_single_language_copy(UiLocale::ZhCn, word),
                Err(CopyViolation::DisallowedEnglishInChinese { .. })
            ),
            "expected ZhCn rejection for prose word {word:?}"
        );
    }

    for chord in ["Mod+Left", "Super+Shift+Up", "Ctrl+Alt+Down", "Mod+Right"] {
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, chord), Ok(()));
    }
    for keycap in [
        "Ctrl",
        "Alt",
        "Shift",
        "Tab",
        "Esc",
        "Escape",
        "Enter",
        "Return",
        "Space",
        "Backspace",
        "Delete",
        "Del",
        "Home",
        "End",
        "PgUp",
        "PgDn",
        "CapsLock",
        "NumLock",
        "PrtSc",
        "Print",
    ] {
        assert!(
            SYSTEM_KEYCAP_PROPER_NOUNS.contains(&keycap),
            "missing keycap {keycap:?}"
        );
        let chord = format!("Mod+{keycap}");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &chord), Ok(()));
    }
    assert!(validate_single_language_copy(UiLocale::ZhCn, "Mod+Settings").is_err());
}
