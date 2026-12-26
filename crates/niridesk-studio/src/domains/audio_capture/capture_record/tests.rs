//! Unit tests for `capture_record` single-language badges, layout invariants, and off-thread
//! folder fallback logic.
//!
//! - **Owns**: Deterministic, display-free pure-Rust edge-case tests without hardcoded host paths,
//!   `env::set_var`, or a live GTK display.
//! - **Does NOT own**: Live `niridesk-capture` recording execution.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::domains::sanitize::is_bidi_or_invisible_format;

type BadgeTriple = (BadgeKind, &'static str, &'static str);
type BadgeFixture = (UiLocale, bool, BadgeKind, &'static str);

const LEGACY_TOOLS: [&str; 4] = ["grim", "slurp", "satty", "wf-recorder"];
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory rooted at `std::env::temp_dir()`, cleaned up on drop even on panic.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_clean_single_line_copy(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "localized copy must not be empty");
    assert_eq!(
        text,
        text.trim(),
        "localized copy must not have outer whitespace: {text:?}"
    );
    assert!(
        !text.chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "localized copy leaked control/bidi character: {text:?}"
    );
    assert_eq!(
        niridesk_design::validate_single_language_copy(loc, text),
        Ok(())
    );
}

#[test]
fn capture_engine_badge_layout_constants_respect_studio_width_budget() {
    // Two recorder option columns (2 * 320px = 640px) must fit inside Studio's 728px min width.
    const { assert!(REC_OPTION_COLUMN_MIN_WIDTH > 0) };
    const { assert!(REC_OPTION_COLUMN_MIN_WIDTH * 2 <= 728) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn capture_engine_badges_obey_single_language_copy_without_legacy_warnings() {
    for loc in UiLocale::ALL {
        for avail in [true, false] {
            let (kind, text, tip): BadgeTriple = format_capture_engine_badge(avail, loc);
            assert_eq!(
                kind,
                if avail {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                }
            );
            assert_clean_single_line_copy(loc, text);
            assert_clean_single_line_copy(loc, tip);
            for removed in LEGACY_TOOLS {
                assert!(
                    !text.contains(removed) && !tip.contains(removed),
                    "legacy tool {removed:?} leaked in {text:?} / {tip:?}"
                );
            }
        }
    }
}

#[test]
fn capture_engine_badges_have_exact_copy_and_distinct_states() {
    let fixtures: [BadgeFixture; 4] = [
        (
            UiLocale::ZhCn,
            true,
            BadgeKind::Ok,
            "niridesk-capture 就绪",
        ),
        (
            UiLocale::ZhCn,
            false,
            BadgeKind::Neutral,
            "合成器截图模式",
        ),
        (
            UiLocale::EnUs,
            true,
            BadgeKind::Ok,
            "niridesk-capture Ready",
        ),
        (
            UiLocale::EnUs,
            false,
            BadgeKind::Neutral,
            "Compositor Capture Mode",
        ),
    ];

    for (loc, avail, expected_kind, expected_text) in fixtures {
        let (kind, text, tip) = format_capture_engine_badge(avail, loc);
        assert_eq!(kind, expected_kind);
        assert_eq!(text, expected_text);
        assert!(!tip.is_empty());
    }

    for loc in UiLocale::ALL {
        let (_, ready_txt, ready_tip) = format_capture_engine_badge(true, loc);
        let (_, fallback_txt, fallback_tip) = format_capture_engine_badge(false, loc);
        assert_ne!(ready_txt, fallback_txt);
        assert_ne!(ready_tip, fallback_tip);
    }

    for avail in [true, false] {
        let (_, zh_txt, zh_tip) = format_capture_engine_badge(avail, UiLocale::ZhCn);
        let (_, en_txt, en_tip) = format_capture_engine_badge(avail, UiLocale::EnUs);
        assert_ne!(zh_txt, en_txt);
        assert_ne!(zh_tip, en_tip);
    }
}

#[test]
fn resolve_existing_folder_target_walks_ancestors_then_existing_home_then_root() {
    let tmp = TempDir::new("cap-folder");
    let base = tmp.path();
    let existing_sub = base.join("captures");
    fs::create_dir_all(&existing_sub).expect("create existing subdir");
    let fallback_home = base.join("fallback-home");
    fs::create_dir_all(&fallback_home).expect("create fallback home");
    let missing_home = base.join("missing-home");
    let file_home = base.join("file-home");
    fs::write(&file_home, b"not a directory").expect("create file home");

    // Existing directory returned as-is.
    assert_eq!(
        resolve_existing_folder_target(base, Some(&fallback_home)),
        base
    );
    // Missing child falls back to existing parent.
    let missing_child = base.join("recordings");
    assert_eq!(
        resolve_existing_folder_target(&missing_child, Some(&fallback_home)),
        base
    );
    // Deep missing children walk ancestors until the nearest existing directory.
    let deep_missing = existing_sub.join("2026/12/session");
    assert_eq!(
        resolve_existing_folder_target(&deep_missing, Some(&fallback_home)),
        existing_sub
    );
    // Path with no existing non-root ancestor prefers an existing home directory over "/".
    let orphan_abs = Path::new("/niridesk-nonexistent-root/no/such/dir");
    assert_eq!(
        resolve_existing_folder_target(orphan_abs, Some(&fallback_home)),
        fallback_home
    );
    // Missing, non-directory, or absent home falls back to "/".
    assert_eq!(
        resolve_existing_folder_target(orphan_abs, Some(&missing_home)),
        Path::new("/")
    );
    assert_eq!(
        resolve_existing_folder_target(orphan_abs, Some(&file_home)),
        Path::new("/")
    );
    assert_eq!(
        resolve_existing_folder_target(orphan_abs, None),
        Path::new("/")
    );
}

#[test]
fn resolve_existing_folder_target_rejects_regular_files() {
    let tmp = TempDir::new("cap-regular-file");
    let base = tmp.path();
    let regular_file = base.join("shot.png");
    fs::write(&regular_file, b"png").expect("create regular file");
    let fallback_home = base.join("fallback-home");
    fs::create_dir_all(&fallback_home).expect("create fallback home");

    // Regular file is never returned as a folder target; resolves to its parent directory.
    assert_eq!(
        resolve_existing_folder_target(&regular_file, Some(&fallback_home)),
        base
    );
    // Missing child under a regular file skips the file and resolves to its parent directory.
    let under_file = regular_file.join("nested/sub");
    assert_eq!(
        resolve_existing_folder_target(&under_file, Some(&fallback_home)),
        base
    );
}

#[test]
fn resolve_existing_folder_target_handles_trailing_slashes_and_special_names() {
    let tmp = TempDir::new("cap-special");
    let special_dir = tmp.path().join("My 'Shots' & 截图 $100% \\ dir");
    fs::create_dir_all(&special_dir).expect("create special dir");
    let fallback_home = tmp.path().join("home-alt");
    fs::create_dir_all(&fallback_home).expect("create fallback home");

    // Existing directory with spaces, quotes, shell metacharacters, backslash, and CJK.
    assert_eq!(
        resolve_existing_folder_target(&special_dir, Some(&fallback_home)),
        special_dir
    );
    // Missing child with trailing slash still resolves to existing parent directory.
    let missing_with_slash = PathBuf::from(format!("{}/missing-sub/", special_dir.display()));
    assert_eq!(
        resolve_existing_folder_target(&missing_with_slash, Some(&fallback_home)),
        special_dir
    );
    // Empty path has no parent and falls back to existing home, then "/".
    assert_eq!(
        resolve_existing_folder_target(Path::new(""), Some(&fallback_home)),
        fallback_home
    );
    assert_eq!(
        resolve_existing_folder_target(Path::new(""), Some(&tmp.path().join("missing-home"))),
        Path::new("/")
    );
    assert_eq!(
        resolve_existing_folder_target(Path::new(""), None),
        Path::new("/")
    );
}

#[test]
fn resolve_existing_folder_target_handles_root_and_relative_paths() {
    let tmp = TempDir::new("cap-relative");
    let fallback_home = tmp.path().join("fallback");
    fs::create_dir_all(&fallback_home).expect("create fallback home");

    // Root directory exists on all POSIX systems and is returned directly.
    assert_eq!(
        resolve_existing_folder_target(Path::new("/"), Some(&fallback_home)),
        Path::new("/")
    );
    assert_eq!(
        resolve_existing_folder_target(Path::new("/"), None),
        Path::new("/")
    );
    // Bare relative filename has parent "" (does not exist), so it falls back to home then "/".
    let bare_missing = Path::new("nonexistent-niridesk-capture-dir");
    assert_eq!(
        resolve_existing_folder_target(bare_missing, Some(&fallback_home)),
        fallback_home
    );
    assert_eq!(
        resolve_existing_folder_target(bare_missing, None),
        Path::new("/")
    );
}

#[cfg(unix)]
#[test]
fn resolve_existing_folder_target_handles_symlinks_and_broken_links() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("cap-symlink");
    let real_dir = tmp.path().join("real-captures");
    fs::create_dir_all(&real_dir).expect("create real dir");
    let fallback_home = tmp.path().join("fallback-home");

    // Valid symlink to an existing directory passes `is_dir()` and is returned verbatim.
    let valid_link = tmp.path().join("link-captures");
    symlink(&real_dir, &valid_link).expect("create valid symlink");
    assert_eq!(
        resolve_existing_folder_target(&valid_link, Some(&fallback_home)),
        valid_link
    );

    // Symlink to a regular file fails `is_dir()` and falls back to its parent dir.
    let regular_file = tmp.path().join("target.png");
    fs::write(&regular_file, b"png").expect("create target file");
    let file_link = tmp.path().join("link-to-file");
    symlink(&regular_file, &file_link).expect("create file symlink");
    assert_eq!(
        resolve_existing_folder_target(&file_link, Some(&fallback_home)),
        tmp.path()
    );

    // Broken symlink fails `is_dir()` (follows link) and falls back cleanly to its parent dir.
    let broken_link = tmp.path().join("broken-link");
    symlink(tmp.path().join("gone-target"), &broken_link).expect("create broken symlink");
    assert_eq!(
        resolve_existing_folder_target(&broken_link, Some(&fallback_home)),
        tmp.path()
    );

    // Child under a valid symlink to an existing directory falls back to the symlink parent.
    let child_under_link = valid_link.join("missing-session");
    assert_eq!(
        resolve_existing_folder_target(&child_under_link, Some(&fallback_home)),
        valid_link
    );
}

#[test]
fn open_folder_error_toast_passes_single_language_copy() {
    let zh = wiring::format_open_folder_error_toast(UiLocale::ZhCn);
    let en = wiring::format_open_folder_error_toast(UiLocale::EnUs);
    assert_ne!(zh, en);

    for loc in UiLocale::ALL {
        let msg = wiring::format_open_folder_error_toast(loc);
        assert_clean_single_line_copy(loc, msg);
        for removed in LEGACY_TOOLS {
            assert!(!msg.contains(removed));
        }
    }
}
