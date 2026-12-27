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

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace codepoints (U+0085 is excluded because
/// it belongs to the C1 control block `0x80..=0x9F`).
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00_u32..=0x1F {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out.push('\u{007F}');
    for cp in 0x80_u32..=0x9F {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out
}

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

#[test]
fn unicode_bidi_controls_and_whitespace_robustness_and_meta_bypass_notes() {
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(NON_CONTROL_NON_ASCII_WS_18.len(), 18);
    assert_eq!(all_65_c0_del_c1().len(), 65);
    assert!(
        NON_CONTROL_NON_ASCII_WS_18
            .iter()
            .all(|c| !c.is_ascii() && !c.is_control() && c.is_whitespace())
    );
    assert!(all_65_c0_del_c1().into_iter().all(char::is_control));

    // Allowlist and forbidden tables stay free of Bidi, C0/DEL/C1 controls, and non-ASCII WS.
    let controls = all_65_c0_del_c1();
    for &entry in ALLOWED_ZH_LATIN_PROPER_NOUNS
        .iter()
        .chain(FORBIDDEN_META_CJK.iter())
        .chain(FORBIDDEN_META_ASCII_LOWER.iter())
    {
        for ch in ALL_17_BIDI
            .iter()
            .chain(NON_CONTROL_NON_ASCII_WS_18.iter())
            .chain(controls.iter())
        {
            assert!(!entry.contains(*ch), "table entry {entry:?} contains {ch:?}");
        }
    }

    // Standalone/surrounding Bidi, C0/DEL/C1, and Unicode WS never panic and preserve separation.
    for ch in ALL_17_BIDI
        .iter()
        .copied()
        .chain(controls.iter().copied())
        .chain(NON_CONTROL_NON_ASCII_WS_18.iter().copied())
    {
        let ws_only = ch.to_string();
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &ws_only), Ok(()));
        // NOTE: `locale::is_cjk_char` classifies `0x3000..=0x303F` (which includes U+3000
        // IDEOGRAPHIC SPACE) as CJK, so `EnUs` rejects standalone U+3000 as `CjkInEnglishCopy`.
        if ch == '\u{3000}' {
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, &ws_only),
                Err(CopyViolation::CjkInEnglishCopy { text: ws_only })
            );
        } else {
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, &ws_only), Ok(()));
        }

        let zh_valid = format!("已启用 {ch}Wi-Fi{ch} 功能");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh_valid), Ok(()));

        let zh_bad = format!("已启用 {ch}Settings{ch} 功能");
        assert!(matches!(
            validate_single_language_copy(UiLocale::ZhCn, &zh_bad),
            Err(CopyViolation::DisallowedEnglishInChinese { ref token, .. })
                if token == "Settings"
        ));

        let zh_split = format!("已启用 Wi{ch}Fi 功能");
        assert!(matches!(
            validate_single_language_copy(UiLocale::ZhCn, &zh_split),
            Err(CopyViolation::DisallowedEnglishInChinese { .. })
        ));

        let en_cjk = format!("Enabled {ch}中文{ch} mode");
        assert!(matches!(
            validate_single_language_copy(UiLocale::EnUs, &en_cjk),
            Err(CopyViolation::CjkInEnglishCopy { .. })
        ));
    }

    // `validator::validate_single_language_copy` strips zero-width/Bidi and control characters
    // before checking `FORBIDDEN_META_CJK` and `FORBIDDEN_META_ASCII_LOWER`, so U+200B inside a
    // forbidden phrase cannot bypass `ForbiddenMetaPhrase` detection in either locale.
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, "当前界面取\u{200B}代说明"),
        Err(CopyViolation::ForbiddenMetaPhrase {
            phrase: "取代",
            text: "当前界面取\u{200B}代说明".to_string(),
        })
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, "Status ext-\u{200B}session-lock notice"),
        Err(CopyViolation::ForbiddenMetaPhrase {
            phrase: "ext-session-lock",
            text: "Status ext-\u{200B}session-lock notice".to_string(),
        })
    );
}

#[test]
fn single_language_purity_boundaries_and_case_insensitive_uniqueness() {
    // `ALLOWED_ZH_LATIN_PROPER_NOUNS` must have zero case-insensitive duplicates to match
    // `matches_allowed_proper_noun`'s `eq_ignore_ascii_case` semantics.
    let mut seen_lower = HashSet::with_capacity(ALLOWED_ZH_LATIN_PROPER_NOUNS.len());
    let mut ci_dups = Vec::new();
    for &entry in ALLOWED_ZH_LATIN_PROPER_NOUNS {
        let low = entry.to_ascii_lowercase();
        if !seen_lower.insert(low) {
            ci_dups.push(entry);
        }
    }
    assert!(
        ci_dups.is_empty(),
        "case-insensitive allowlist duplicates found: {ci_dups:?}"
    );

    // Pure empty/punctuation strings pass both locales.
    for empty_or_punct in ["", "   ", "· | () [] {} :;,.!?"] {
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, empty_or_punct), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, empty_or_punct), Ok(()));
    }

    // Mixed-case forbidden ASCII meta phrase is rejected in both locales.
    assert!(matches!(
        validate_single_language_copy(UiLocale::EnUs, "Using ExT-sEsSiOn-LoCk backend"),
        Err(CopyViolation::ForbiddenMetaPhrase { phrase: "ext-session-lock", .. })
    ));
    assert!(matches!(
        validate_single_language_copy(UiLocale::ZhCn, "使用 ExT-sEsSiOn-LoCk 后端"),
        Err(CopyViolation::ForbiddenMetaPhrase { phrase: "ext-session-lock", .. })
    ));

    // Bilingual concatenation detection on both `·` and `|` separators, without false positives
    // on allowlisted nouns or keychords.
    for sep in ['·', '|'] {
        assert!(matches!(
            validate_single_language_copy(UiLocale::ZhCn, &format!("系统设置 {sep} Open settings")),
            Err(CopyViolation::BilingualConcatenation { .. })
        ));
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &format!("桌面组件 {sep} Wi-Fi")),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &format!("快捷键 {sep} Mod+Left")),
            Ok(())
        );
    }

    // Validator-trimmed surrounding punctuation around allowlisted entries passes cleanly.
    for wrapped in ["(Wi-Fi)", "[PipeWire]", "{Alacritty}", "\"MangoHud\"", "'VRR'", "OKLab,"] {
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, wrapped), Ok(()));
    }

    // Function keys, units, hex colors, handles, paths, sysctl/filenames, and IANA timezones.
    for ok_tok in [
        "F1", "F12", "F24", "v1.0", "V2.3.4", "3840x2160", "1.25x", "160Hz", "65°C", "512MiB",
        "1080p", "#39c5bb", "#39c5bbff", "@archuser", "/etc/fstab", "~/.config/niri",
        "vm.swappiness", "config.kdl", "libpam.so.0", "UTC", "UTC+8", "GMT-5:30",
        "Asia/Shanghai", "Mod+Wheel", "Ctrl+Shift+Page_Up", "XF86+AudioPlay",
    ] {
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, ok_tok),
            Ok(()),
            "expected ZhCn ok for {ok_tok:?}"
        );
    }
    for bad_tok in ["F0", "F25", "Fn", "#1234a", "#39c5bg", "foo.bar", "Mars/Olympus", "Mod+hello"] {
        assert!(
            matches!(
                validate_single_language_copy(UiLocale::ZhCn, bad_tok),
                Err(CopyViolation::DisallowedEnglishInChinese { .. })
            ),
            "expected ZhCn rejection for {bad_tok:?}"
        );
    }
}
