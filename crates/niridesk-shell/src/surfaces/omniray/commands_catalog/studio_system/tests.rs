//! Unit tests for `studio_system` slice concatenation, safety bounds, and text sanitization.
//!
//! # Responsibilities
//! - Verifies `STUDIO_SETTINGS_SYSTEM` preserves exact submodule counts, field-by-field ordering,
//!   domain tab partitions, valid IDs, icon/keyword hygiene, and strict single-language copy purity.
//! - Verifies `audit_command_catalog_copy` exact checked field count across `OS_ACTIONS` and
//!   `STUDIO_SETTINGS`.
//! - Verifies `validate_catalog_field_safety` and `sanitize_catalog_text` exhaustively across all
//!   17 canonical Unicode Bidi/invisible format chars, all 65 C0/C1 control chars, Unicode
//!   whitespace collapsing, `require_non_empty`, and UTF-8 byte-boundary truncation.
//! - Pure Rust, zero hardcoded host paths, zero `env::set_var`, zero GTK display requirement.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale, is_valid_studio_card_id};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::super::STUDIO_SETTINGS;
use super::super::actions::OS_ACTIONS;
use super::super::studio_core::StudioSettingEntry;
use super::audit::{
    MAX_CATALOG_COPY_BYTES, MAX_CATALOG_ID_BYTES, MAX_CATALOG_KEYWORDS_BYTES,
    sanitize_catalog_text, validate_catalog_field_safety,
};
use super::packages_notif_configs::ENTRIES_PACKAGES_NOTIF_CONFIGS;
use super::perf_and_storage::ENTRIES_PERF_AND_STORAGE;
use super::wave_extensions::ENTRIES_WAVE_EXTENSIONS;
use super::{STUDIO_SETTINGS_SYSTEM, SYSTEM_SETTINGS_LEN, audit_command_catalog_copy};

type SubmoduleSlice = &'static [StudioSettingEntry];
type EntryAssertPair = (&'static StudioSettingEntry, &'static StudioSettingEntry);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const SAFE_UNICODE_NEIGHBORS: [char; 15] = [
    '…', '中', '🦀', '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
];

const _: () = {
    assert!(MAX_CATALOG_ID_BYTES == 128);
    assert!(MAX_CATALOG_COPY_BYTES == 512);
    assert!(MAX_CATALOG_KEYWORDS_BYTES == 1024);
    assert!(ALL_17_BIDI.len() == 17);
    assert!(
        SYSTEM_SETTINGS_LEN
            == ENTRIES_PERF_AND_STORAGE.len()
                + ENTRIES_PACKAGES_NOTIF_CONFIGS.len()
                + ENTRIES_WAVE_EXTENSIONS.len()
    );
    assert!(STUDIO_SETTINGS_SYSTEM.len() == SYSTEM_SETTINGS_LEN);
};

fn assert_entries_identical((lhs, rhs): EntryAssertPair) {
    assert_eq!(lhs.tab, rhs.tab);
    assert_eq!(lhs.card_id, rhs.card_id);
    assert_eq!(lhs.icon_name, rhs.icon_name);
    assert_eq!(lhs.title_zh, rhs.title_zh);
    assert_eq!(lhs.title_en, rhs.title_en);
    assert_eq!(lhs.subtitle_zh, rhs.subtitle_zh);
    assert_eq!(lhs.subtitle_en, rhs.subtitle_en);
    assert_eq!(lhs.keywords, rhs.keywords);
}

#[test]
fn studio_system_concat_preserves_counts_order_and_safe_fields() {
    assert_eq!(ENTRIES_PERF_AND_STORAGE.len(), 24);
    assert_eq!(ENTRIES_PACKAGES_NOTIF_CONFIGS.len(), 28);
    assert_eq!(ENTRIES_WAVE_EXTENSIONS.len(), 13);
    assert_eq!(STUDIO_SETTINGS_SYSTEM.len(), 65);

    // Ordering invariants across submodule boundaries.
    assert_eq!(STUDIO_SETTINGS_SYSTEM[0].card_id, "perf-modes");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[17].card_id, "storage-system-cleaner");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[23].card_id, "services-journal");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[24].card_id, "pkg-app-store");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[51].card_id, "configs-portable-bundle");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[52].card_id, "display-overview-gestures");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[61].card_id, "appearance-rail-placement");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[64].card_id, "perf-power-endurance");

    let mut seen = HashSet::with_capacity(STUDIO_SETTINGS_SYSTEM.len());
    for entry in STUDIO_SETTINGS_SYSTEM {
        assert!(is_valid_studio_card_id(entry.card_id));
        assert!(seen.insert(entry.card_id), "duplicate card_id {}", entry.card_id);
        assert!(validate_catalog_field_safety("card_id", entry.card_id, MAX_CATALOG_ID_BYTES, true).is_ok());
        assert!(validate_catalog_field_safety("icon", entry.icon_name, MAX_CATALOG_ID_BYTES, true).is_ok());
        assert!(validate_catalog_field_safety("keywords", entry.keywords, MAX_CATALOG_KEYWORDS_BYTES, true).is_ok());
        assert!(validate_catalog_field_safety("title_zh", entry.title_zh, MAX_CATALOG_COPY_BYTES, true).is_ok());
        assert!(validate_catalog_field_safety("title_en", entry.title_en, MAX_CATALOG_COPY_BYTES, true).is_ok());
        assert!(validate_catalog_field_safety("subtitle_zh", entry.subtitle_zh, MAX_CATALOG_COPY_BYTES, true).is_ok());
        assert!(validate_catalog_field_safety("subtitle_en", entry.subtitle_en, MAX_CATALOG_COPY_BYTES, true).is_ok());
    }

    assert!(STUDIO_SETTINGS_SYSTEM.iter().any(|e| e.tab == StudioTab::PerformanceGaming));
    assert!(STUDIO_SETTINGS_SYSTEM.iter().any(|e| e.tab == StudioTab::StorageServices));
    assert!(STUDIO_SETTINGS_SYSTEM.iter().any(|e| e.tab == StudioTab::PackagesSecurity));
    assert!(STUDIO_SETTINGS_SYSTEM.iter().any(|e| e.tab == StudioTab::NotificationsKeybinds));
    assert!(STUDIO_SETTINGS_SYSTEM.iter().any(|e| e.tab == StudioTab::ConfigsAudit));
    assert!(audit_command_catalog_copy().is_ok());
}

#[test]
fn studio_system_concat_matches_submodule_slices_field_by_field() {
    let slices: [SubmoduleSlice; 3] = [
        ENTRIES_PERF_AND_STORAGE,
        ENTRIES_PACKAGES_NOTIF_CONFIGS,
        ENTRIES_WAVE_EXTENSIONS,
    ];
    let mut cursor = 0_usize;
    for slice in slices {
        for expected in slice {
            assert_entries_identical((&STUDIO_SETTINGS_SYSTEM[cursor], expected));
            cursor += 1;
        }
    }
    assert_eq!(cursor, STUDIO_SETTINGS_SYSTEM.len());
}

#[test]
fn studio_system_submodule_domain_tab_partitions_are_exact() {
    assert!(
        ENTRIES_PERF_AND_STORAGE[..13]
            .iter()
            .all(|e| e.tab == StudioTab::PerformanceGaming)
    );
    assert!(
        ENTRIES_PERF_AND_STORAGE[13..]
            .iter()
            .all(|e| e.tab == StudioTab::StorageServices)
    );
    assert!(
        ENTRIES_PACKAGES_NOTIF_CONFIGS[..13]
            .iter()
            .all(|e| e.tab == StudioTab::PackagesSecurity)
    );
    assert!(
        ENTRIES_PACKAGES_NOTIF_CONFIGS[13..18]
            .iter()
            .all(|e| e.tab == StudioTab::NotificationsKeybinds)
    );
    assert!(
        ENTRIES_PACKAGES_NOTIF_CONFIGS[18..]
            .iter()
            .all(|e| e.tab == StudioTab::ConfigsAudit)
    );

    for expected_tab in [
        StudioTab::DisplayInput,
        StudioTab::AudioCapture,
        StudioTab::StorageServices,
        StudioTab::Appearance,
        StudioTab::PackagesSecurity,
        StudioTab::NetworkRemote,
        StudioTab::PerformanceGaming,
    ] {
        assert!(
            ENTRIES_WAVE_EXTENSIONS.iter().any(|e| e.tab == expected_tab),
            "ENTRIES_WAVE_EXTENSIONS missing {expected_tab:?}"
        );
    }
}

#[test]
fn studio_system_entries_preserve_accessors_icon_hygiene_keywords_and_copy_purity() {
    for entry in STUDIO_SETTINGS_SYSTEM {
        assert_eq!(entry.title(UiLocale::ZhCn), entry.title_zh);
        assert_eq!(entry.title(UiLocale::EnUs), entry.title_en);
        assert_eq!(entry.subtitle(UiLocale::ZhCn), entry.subtitle_zh);
        assert_eq!(entry.subtitle(UiLocale::EnUs), entry.subtitle_en);
        assert!(
            entry.icon_name.ends_with("-symbolic"),
            "icon '{}' on '{}' should use symbolic suffix",
            entry.icon_name,
            entry.card_id
        );
        assert_eq!(entry.keywords, entry.keywords.trim(), "untrimmed keywords on {}", entry.card_id);
        assert!(!entry.keywords.contains("  "), "double space in keywords on {}", entry.card_id);

        for loc in UiLocale::ALL {
            assert_eq!(entry.badge(loc), entry.tab.label(loc));
            assert_eq!(
                validate_single_language_copy(loc, entry.title(loc)),
                Ok(()),
                "title purity failed for {} ({loc:?})",
                entry.card_id
            );
            assert_eq!(
                validate_single_language_copy(loc, entry.subtitle(loc)),
                Ok(()),
                "subtitle purity failed for {} ({loc:?})",
                entry.card_id
            );
            assert_eq!(
                validate_single_language_copy(loc, entry.badge(loc)),
                Ok(()),
                "badge purity failed for {} ({loc:?})",
                entry.card_id
            );
        }
    }
}

#[test]
fn audit_command_catalog_copy_returns_exact_checked_field_count() {
    let expected = (OS_ACTIONS.len() + STUDIO_SETTINGS.len()) * UiLocale::ALL.len() * 3;
    assert_eq!(audit_command_catalog_copy(), Ok(expected));
}

#[test]
fn catalog_safety_validator_and_sanitizer_handle_whitespace_nul_bidi_and_bounds() {
    // Whitespace (`\t`, `\n`, `\r`, NBSP) MUST collapse to single ASCII spaces BEFORE `is_control()`.
    let dirty = "  \tSystem\n\r\u{00A0}Settings\x1b\0\u{202E}Panel\u{2066}\x7f  控制\t\n面板  ";
    assert_eq!(sanitize_catalog_text(dirty, 128), "System SettingsPanel 控制 面板");

    // UTF-8 char-boundary truncation never splits a multi-byte CJK character or leaves trailing spaces.
    assert_eq!(sanitize_catalog_text("控制面板 设置", 10), "控制面");
    assert_eq!(sanitize_catalog_text("abc def", 4), "abc");
    assert_eq!(sanitize_catalog_text("控制", 2), "");

    // Strict validator rejects empty, NUL, control chars, Bidi marks/isolates, and oversized fields.
    assert!(validate_catalog_field_safety("f", "  \t\n ", 64, true).is_err());
    assert!(validate_catalog_field_safety("f", "ok\0bad", 64, true).is_err());
    assert!(validate_catalog_field_safety("f", "ok\x1bbad", 64, true).is_err());
    assert!(validate_catalog_field_safety("f", "ok\nbad", 64, true).is_err());
    for bidi in ['\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202E}', '\u{2066}', '\u{2069}'] {
        let sample = format!("ok{bidi}bad");
        assert!(
            validate_catalog_field_safety("f", &sample, 64, true).is_err(),
            "expected U+{:04X} to be rejected",
            bidi as u32
        );
    }
    assert!(validate_catalog_field_safety("f", "abcdef", 5, true).is_err());
    assert!(validate_catalog_field_safety("f", "安全标题 Safe", 64, true).is_ok());
}

#[test]
fn validate_catalog_field_safety_exhaustively_rejects_all_17_bidi_and_65_controls() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch));
        let expected_hex = format!("U+{:04X}", ch as u32);
        for sample in [ch.to_string(), format!("ok{ch}bad")] {
            let err = validate_catalog_field_safety("lbl", &sample, 64, true)
                .expect_err("bidi char must be rejected");
            assert!(err.contains("lbl"), "missing label in {err:?}");
            assert!(err.contains("Bidi"), "missing Bidi tag in {err:?}");
            assert!(err.contains(&expected_hex), "missing {expected_hex} in {err:?}");
        }
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let sample = format!("a{ch}b");
        let err = validate_catalog_field_safety("ctrl", &sample, 64, true)
            .expect_err("control char must be rejected");
        assert!(err.contains("ctrl"), "missing label in {err:?}");
        if ch == '\0' {
            assert!(err.contains("NUL"), "expected NUL message, got {err:?}");
        } else {
            let expected_hex = format!("U+{:04X}", ch as u32);
            assert!(err.contains("control char"), "missing control tag in {err:?}");
            assert!(err.contains(&expected_hex), "missing {expected_hex} in {err:?}");
        }
    }
    assert_eq!(seen, 65);

    for safe in SAFE_UNICODE_NEIGHBORS {
        assert!(!is_bidi_or_invisible_format(safe));
        // Some safe neighbors (`U+200A`, `U+2029`, `U+202F`, `U+205F`) are Unicode whitespace:
        // allowed standalone when optional, and allowed embedded when non-empty is required.
        let standalone = safe.to_string();
        let embedded = format!("x{safe}y");
        assert_eq!(
            validate_catalog_field_safety("safe", &standalone, 16, false),
            Ok(()),
            "safe char U+{:04X} must pass when optional",
            safe as u32
        );
        assert_eq!(
            validate_catalog_field_safety("safe", &embedded, 16, true),
            Ok(()),
            "embedded safe char U+{:04X} must pass when required",
            safe as u32
        );
    }
}

#[test]
fn validate_catalog_field_safety_handles_empty_flag_and_utf8_byte_bounds() {
    // require_non_empty = true rejects empty and whitespace-only strings.
    for blank in ["", "   ", "\u{00A0}\u{3000}"] {
        let err = validate_catalog_field_safety("req", blank, 64, true)
            .expect_err("blank must fail when required");
        assert!(err.contains("empty"), "got {err:?}");
    }
    // require_non_empty = false allows empty / plain Unicode spaces, but still rejects controls/Bidi.
    for blank in ["", "   ", "\u{00A0}\u{3000}"] {
        assert_eq!(validate_catalog_field_safety("opt", blank, 64, false), Ok(()));
    }
    for bad in ["\t", "\n", "\r", "\0", "\u{200B}"] {
        assert!(
            validate_catalog_field_safety("opt", bad, 64, false).is_err(),
            "forbidden char {bad:?} must still fail when optional"
        );
    }

    // max_bytes == 0 interaction with require_non_empty.
    assert_eq!(validate_catalog_field_safety("z", "", 0, false), Ok(()));
    let empty_err = validate_catalog_field_safety("z", "", 0, true).unwrap_err();
    assert!(empty_err.contains("empty"));
    let bound_err = validate_catalog_field_safety("z", "a", 0, false).unwrap_err();
    assert!(bound_err.contains("1 bytes") && bound_err.contains("0"));

    // Exact byte-length boundaries (UTF-8 bytes, NOT scalar counts).
    assert_eq!(validate_catalog_field_safety("ascii", "abcde", 5, true), Ok(()));
    let over = validate_catalog_field_safety("ascii", "abcdef", 5, true).unwrap_err();
    assert!(over.contains("6 bytes") && over.contains("5"));
    assert_eq!(validate_catalog_field_safety("cjk", "安全", 6, true), Ok(()));
    assert!(validate_catalog_field_safety("cjk", "安全", 5, true).is_err());
    assert_eq!(validate_catalog_field_safety("emoji", "🦀", 4, true), Ok(()));
    assert!(validate_catalog_field_safety("emoji", "🦀", 3, true).is_err());

    // Exact catalog constant ceilings and empty/non-ASCII labels.
    assert_eq!(
        validate_catalog_field_safety("", &"x".repeat(MAX_CATALOG_ID_BYTES), MAX_CATALOG_ID_BYTES, true),
        Ok(())
    );
    assert!(
        validate_catalog_field_safety(
            "字段",
            &"x".repeat(MAX_CATALOG_ID_BYTES + 1),
            MAX_CATALOG_ID_BYTES,
            true
        )
        .is_err()
    );
    assert_eq!(
        validate_catalog_field_safety("copy", &"y".repeat(MAX_CATALOG_COPY_BYTES), MAX_CATALOG_COPY_BYTES, true),
        Ok(())
    );
    assert!(
        validate_catalog_field_safety("copy", &"y".repeat(MAX_CATALOG_COPY_BYTES + 1), MAX_CATALOG_COPY_BYTES, true)
            .is_err()
    );
    assert_eq!(
        validate_catalog_field_safety(
            "kw",
            &"z".repeat(MAX_CATALOG_KEYWORDS_BYTES),
            MAX_CATALOG_KEYWORDS_BYTES,
            true
        ),
        Ok(())
    );
    assert!(
        validate_catalog_field_safety(
            "kw",
            &"z".repeat(MAX_CATALOG_KEYWORDS_BYTES + 1),
            MAX_CATALOG_KEYWORDS_BYTES,
            true
        )
        .is_err()
    );
}

#[test]
fn sanitize_catalog_text_strips_all_17_bidi_and_collapses_all_65_controls() {
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_catalog_text(&ch.to_string(), 32), "");
        assert_eq!(sanitize_catalog_text(&format!("x{ch}y"), 32), "xy");
        assert_eq!(sanitize_catalog_text(&format!("a {ch} b"), 32), "a b");
        assert_eq!(sanitize_catalog_text(&format!("{ch}  word"), 32), "word");
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_catalog_text(&format!("a{ch}b"), 32),
            expected,
            "control U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(seen, 65);

    assert_eq!(
        sanitize_catalog_text("\u{00A0}\u{2003}a\u{2028}b\u{2029}c\u{3000}", 32),
        "a b c"
    );
    assert_eq!(
        sanitize_catalog_text(" \t\r\n\x00\x1b\u{202E}\u{FEFF} ", 32),
        ""
    );
}

#[test]
fn sanitize_catalog_text_respects_utf8_byte_bounds_and_round_trips_safely() {
    assert_eq!(sanitize_catalog_text("", 16), "");
    assert_eq!(sanitize_catalog_text("abc", 0), "");
    assert_eq!(sanitize_catalog_text("ok", usize::MAX), "ok");

    // Pending-space accounting prevents trailing spaces and respects multi-byte scalar boundaries.
    assert_eq!(sanitize_catalog_text("ab cd", 3), "ab");
    assert_eq!(sanitize_catalog_text("ab cd", 4), "ab c");
    assert_eq!(sanitize_catalog_text("ab 中", 4), "ab");
    assert_eq!(sanitize_catalog_text("ab 中", 5), "ab");
    assert_eq!(sanitize_catalog_text("ab 中", 6), "ab 中");
    assert_eq!(sanitize_catalog_text("a 🦀", 5), "a");
    assert_eq!(sanitize_catalog_text("a 🦀", 6), "a 🦀");
    assert_eq!(sanitize_catalog_text("🦀a", 3), "");
    assert_eq!(sanitize_catalog_text("🦀a", 4), "🦀");
    assert_eq!(sanitize_catalog_text("🦀a", 5), "🦀a");
    assert_eq!(sanitize_catalog_text("ab\t\n\u{200B}cd", 3), "ab");
    assert_eq!(sanitize_catalog_text("ab\t\n\u{200B}cd", 4), "ab c");

    // Sweep every byte boundary of a mixed ASCII/CJK/emoji/control/Bidi sample.
    let hostile = "  \u{202E}控制\r\n\u{0085}\x00🦀é\t面板\u{2066}  ";
    for cap in 0..=32 {
        let clean = sanitize_catalog_text(hostile, cap);
        assert!(clean.len() <= cap, "exceeded {cap} bytes: {clean:?}");
        assert!(!clean.starts_with(' ') && !clean.ends_with(' '));
        assert!(!clean.contains("  "));
        assert_eq!(
            validate_catalog_field_safety("out", &clean, cap, false),
            Ok(()),
            "sanitized output failed safety check for cap={cap}: {clean:?}"
        );
        assert_eq!(sanitize_catalog_text(&clean, cap), clean, "not idempotent for cap={cap}");
    }
}

#[test]
fn studio_system_entries_survive_catalog_sanitizer_losslessly() {
    for entry in STUDIO_SETTINGS_SYSTEM {
        assert_eq!(
            sanitize_catalog_text(entry.card_id, MAX_CATALOG_ID_BYTES),
            entry.card_id,
            "card_id changed under sanitizer: {}",
            entry.card_id
        );
        assert_eq!(
            sanitize_catalog_text(entry.icon_name, MAX_CATALOG_ID_BYTES),
            entry.icon_name,
            "icon_name changed under sanitizer: {}",
            entry.card_id
        );
        assert_eq!(
            sanitize_catalog_text(entry.keywords, MAX_CATALOG_KEYWORDS_BYTES),
            entry.keywords,
            "keywords changed under sanitizer: {}",
            entry.card_id
        );
        for loc in UiLocale::ALL {
            assert_eq!(
                sanitize_catalog_text(entry.title(loc), MAX_CATALOG_COPY_BYTES),
                entry.title(loc),
                "title changed under sanitizer for {} ({loc:?})",
                entry.card_id
            );
            assert_eq!(
                sanitize_catalog_text(entry.subtitle(loc), MAX_CATALOG_COPY_BYTES),
                entry.subtitle(loc),
                "subtitle changed under sanitizer for {} ({loc:?})",
                entry.card_id
            );
        }
    }
}

#[test]
fn validate_catalog_field_safety_handles_multi_violation_and_unicode_script_edges() {
    // Non-ASCII valid scripts (CJK, accented Latin, Cyrillic, Greek, full-width punctuation).
    for sample in [
        "系统设置：网络与代理（高级）",
        "Café & Résumé — 参数",
        "Параметры · Ρυθμίσεις",
        "a\u{0301}e\u{0302}", // combining acute / circumflex marks are allowed
    ] {
        assert_eq!(
            validate_catalog_field_safety("script", sample, MAX_CATALOG_COPY_BYTES, true),
            Ok(()),
            "valid Unicode sample rejected: {sample:?}"
        );
    }

    // Multiple simultaneous violations still deterministically return Err with the field label.
    for hostile in [
        format!("{}\0\u{202E}", "a".repeat(MAX_CATALOG_ID_BYTES + 10)),
        format!("\x1b\u{2066}{}", " ".repeat(MAX_CATALOG_ID_BYTES + 4)),
        format!("ok\u{200D}\x7f\n{}", "中".repeat(40)),
    ] {
        let err = validate_catalog_field_safety("multi", &hostile, MAX_CATALOG_ID_BYTES, true)
            .expect_err("multi-violation input must be rejected");
        assert!(err.contains("multi"), "missing label in {err:?}");
    }

    // Emoji ZWJ sequence contains U+200D (stripped by sanitizer, rejected by strict validator).
    let zwj_emoji = "👨\u{200D}💻";
    assert!(validate_catalog_field_safety("zwj", zwj_emoji, 32, true).is_err());
    assert_eq!(sanitize_catalog_text(zwj_emoji, 32), "👨💻");
    assert_eq!(
        validate_catalog_field_safety("zwj", &sanitize_catalog_text(zwj_emoji, 32), 32, true),
        Ok(())
    );
}
