//! Unit tests for `capture_record` single-language badges and off-thread folder fallback logic.
//!
//! - **Owns**: Offline pure-logic tests without requiring a live GTK display.
//! - **Does NOT own**: Live `niridesk-capture` recording execution.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

#[test]
fn capture_engine_badges_obey_single_language_copy_without_legacy_warnings() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        for avail in [true, false] {
            let (kind, text, tip) = format_capture_engine_badge(avail, loc);
            assert_eq!(kind, if avail { BadgeKind::Ok } else { BadgeKind::Neutral });
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, text),
                Ok(())
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, tip),
                Ok(())
            );
            for removed in ["grim", "slurp", "satty"] {
                assert!(!text.contains(removed) && !tip.contains(removed));
            }
        }
    }
}

#[test]
fn resolve_existing_folder_target_falls_back_to_parent_then_home() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "niridesk-cap-folder-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();

    // Existing directory returned as-is.
    assert_eq!(
        resolve_existing_folder_target(&base, Some(Path::new("/home/fallback"))),
        base
    );
    // Missing child falls back to existing parent.
    let missing_child = base.join("recordings");
    assert_eq!(
        resolve_existing_folder_target(&missing_child, Some(Path::new("/home/fallback"))),
        base
    );
    // Missing parent falls back to provided home, then "/".
    let deep_missing = base.join("no/such/dir");
    assert_eq!(
        resolve_existing_folder_target(&deep_missing, Some(Path::new("/home/fallback"))),
        Path::new("/home/fallback")
    );
    assert_eq!(
        resolve_existing_folder_target(&deep_missing, None),
        Path::new("/")
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn open_folder_error_toast_passes_single_language_copy() {
    for loc in UiLocale::ALL {
        let msg = wiring::format_open_folder_error_toast(loc);
        assert_eq!(niridesk_design::validate_single_language_copy(loc, msg), Ok(()));
    }
}
