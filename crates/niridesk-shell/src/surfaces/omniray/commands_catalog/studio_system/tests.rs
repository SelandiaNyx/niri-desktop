//! Unit tests for `studio_system` slice concatenation, safety bounds, and text sanitization.
//!
//! # Responsibilities
//! - Verifies `STUDIO_SETTINGS_SYSTEM` preserves exact submodule counts, ordering, valid IDs,
//!   and clean metadata after the modular split.
//! - Verifies control/NUL/Bidi detection and `sanitize_catalog_text` whitespace-before-control
//!   collapsing plus UTF-8 char-boundary truncation.

use std::collections::HashSet;

use niridesk_ipc::{StudioTab, is_valid_studio_card_id};

use super::audit::{
    MAX_CATALOG_COPY_BYTES, MAX_CATALOG_ID_BYTES, MAX_CATALOG_KEYWORDS_BYTES,
    sanitize_catalog_text, validate_catalog_field_safety,
};
use super::packages_notif_configs::ENTRIES_PACKAGES_NOTIF_CONFIGS;
use super::perf_and_storage::ENTRIES_PERF_AND_STORAGE;
use super::wave_extensions::ENTRIES_WAVE_EXTENSIONS;
use super::{STUDIO_SETTINGS_SYSTEM, audit_command_catalog_copy};

#[test]
fn studio_system_concat_preserves_counts_order_and_safe_fields() {
    assert_eq!(ENTRIES_PERF_AND_STORAGE.len(), 23);
    assert_eq!(ENTRIES_PACKAGES_NOTIF_CONFIGS.len(), 27);
    assert_eq!(ENTRIES_WAVE_EXTENSIONS.len(), 12);
    assert_eq!(STUDIO_SETTINGS_SYSTEM.len(), 62);

    // Ordering invariants across submodule boundaries.
    assert_eq!(STUDIO_SETTINGS_SYSTEM[0].card_id, "perf-modes");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[22].card_id, "services-journal");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[23].card_id, "pkg-app-store");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[49].card_id, "configs-portable-bundle");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[50].card_id, "display-overview-gestures");
    assert_eq!(STUDIO_SETTINGS_SYSTEM[61].card_id, "perf-power-endurance");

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
