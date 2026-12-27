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

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Exact 18 non-control non-ASCII Unicode whitespace scalar values
/// (`char::is_whitespace() && !char::is_control() && ch != ' '`).
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x0000_u32..=0x001F {
        out.push(char::from_u32(cp).unwrap());
    }
    out.push('\u{007F}');
    for cp in 0x0080_u32..=0x009F {
        out.push(char::from_u32(cp).unwrap());
    }
    out
}

#[test]
fn unicode_fixture_sets_and_localized_copy_reject_bidi_controls_and_unicode_ws() {
    use std::collections::HashSet;

    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    assert_eq!(
        ALL_17_BIDI_CHARS.iter().copied().collect::<HashSet<_>>().len(),
        17
    );
    assert!(
        ALL_17_BIDI_CHARS
            .iter()
            .all(|&c| is_bidi_or_invisible_format(c))
    );

    let controls = all_65_c0_del_c1_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));

    assert_eq!(NON_CONTROL_NON_ASCII_WS_18.len(), 18);
    assert!(
        NON_CONTROL_NON_ASCII_WS_18
            .iter()
            .all(|c| c.is_whitespace() && !c.is_control() && *c != ' ')
    );

    for loc in UiLocale::ALL {
        let mut samples = vec![wiring::format_open_folder_error_toast(loc)];
        for avail in [true, false] {
            let (_, text, tip) = format_capture_engine_badge(avail, loc);
            samples.push(text);
            samples.push(tip);
        }
        for sample in samples {
            assert!(sample.chars().count() <= 128, "copy too long: {sample:?}");
            for ch in sample.chars() {
                assert!(!ALL_17_BIDI_CHARS.contains(&ch), "bidi leaked: {sample:?}");
                assert!(!controls.contains(&ch), "control leaked: {sample:?}");
                assert!(
                    !NON_CONTROL_NON_ASCII_WS_18.contains(&ch),
                    "non-ASCII WS leaked: {sample:?}"
                );
            }
        }
    }
}

#[test]
fn format_capture_engine_badge_and_toast_are_deterministic() {
    for loc in UiLocale::ALL {
        assert_eq!(
            wiring::format_open_folder_error_toast(loc),
            wiring::format_open_folder_error_toast(loc)
        );
        for avail in [true, false] {
            assert_eq!(
                format_capture_engine_badge(avail, loc),
                format_capture_engine_badge(avail, loc)
            );
        }
    }
}

#[test]
fn resolve_existing_folder_target_preserves_bidi_unicode_ws_and_control_dir_names() {
    let tmp = TempDir::new("cap-unicode-dir");
    let base = tmp.path();
    let fallback_home = base.join("home");
    fs::create_dir_all(&fallback_home).expect("create fallback home");

    // Directory name embedding all 17 Bidi/invisible format chars and 18 non-ASCII WS chars.
    let mut name = String::from("dir-");
    for ch in ALL_17_BIDI_CHARS {
        name.push(ch);
    }
    for ch in NON_CONTROL_NON_ASCII_WS_18 {
        name.push(ch);
    }
    name.push_str("-end");
    let exotic_dir = base.join(&name);
    fs::create_dir_all(&exotic_dir).expect("create exotic unicode dir");

    // Exact path preserved verbatim for filesystem launch.
    assert_eq!(
        resolve_existing_folder_target(&exotic_dir, Some(&fallback_home)),
        exotic_dir
    );
    // Missing child under exotic directory resolves back to the exotic parent.
    let missing_child = exotic_dir.join("missing/nested");
    assert_eq!(
        resolve_existing_folder_target(&missing_child, Some(&fallback_home)),
        exotic_dir
    );

    // Safe POSIX control char (BEL \x07, tab \t, newline \n) in directory name is preserved.
    let ctrl_dir = base.join("cap\x07\t\nctrl");
    fs::create_dir_all(&ctrl_dir).expect("create ctrl dir");
    assert_eq!(
        resolve_existing_folder_target(&ctrl_dir, Some(&fallback_home)),
        ctrl_dir
    );
    assert_eq!(
        resolve_existing_folder_target(&ctrl_dir.join("nope"), Some(&fallback_home)),
        ctrl_dir
    );
}

#[test]
fn resolve_existing_folder_target_handles_deep_missing_dot_segments_and_duplicate_slashes() {
    let tmp = TempDir::new("cap-deep");
    let base = tmp.path();
    let fallback_home = base.join("home");
    fs::create_dir_all(&fallback_home).expect("create fallback home");

    // Build a 64-level non-existent hierarchy under `base`.
    let mut deep = base.to_path_buf();
    for i in 0..64_usize {
        deep.push(format!("lvl-{i}"));
    }
    assert_eq!(
        resolve_existing_folder_target(&deep, Some(&fallback_home)),
        base
    );

    // Multiple consecutive slashes resolve cleanly to `base`.
    let dup_slashes = PathBuf::from(format!("{}///missing//sub///", base.display()));
    assert_eq!(
        resolve_existing_folder_target(&dup_slashes, Some(&fallback_home)),
        base
    );

    // Duplicate root slashes resolve to "/".
    assert_eq!(
        resolve_existing_folder_target(Path::new("//"), Some(&fallback_home)),
        Path::new("/")
    );

    // Nested relative missing path falls back to existing home, then "/".
    let rel_nested = Path::new("no-such-rel/a/b/c");
    assert_eq!(
        resolve_existing_folder_target(rel_nested, Some(&fallback_home)),
        fallback_home
    );
    assert_eq!(
        resolve_existing_folder_target(rel_nested, None),
        Path::new("/")
    );

    // Dot/parent segments pointing to an existing directory resolve verbatim.
    let sub = base.join("sub");
    fs::create_dir_all(&sub).expect("create sub");
    let with_dotdot = sub.join("..");
    assert!(with_dotdot.is_dir());
    assert_eq!(
        resolve_existing_folder_target(&with_dotdot, Some(&fallback_home)),
        with_dotdot
    );
}

#[test]
fn resolve_existing_folder_target_handles_edge_case_home_values() {
    let tmp = TempDir::new("cap-home-edge");
    let base = tmp.path();
    let file_home = base.join("file-home");
    fs::write(&file_home, b"not a dir").expect("create file home");
    let orphan = Path::new("/niridesk-definitely-missing-root/a/b");

    // Empty home path is not a directory -> falls back to "/".
    assert_eq!(
        resolve_existing_folder_target(orphan, Some(Path::new(""))),
        Path::new("/")
    );
    // Relative missing home path -> falls back to "/".
    assert_eq!(
        resolve_existing_folder_target(orphan, Some(Path::new("nonexistent-rel-home"))),
        Path::new("/")
    );
    // Regular file home with trailing slash -> not a directory -> falls back to "/".
    let file_home_slash = PathBuf::from(format!("{}/", file_home.display()));
    assert_eq!(
        resolve_existing_folder_target(orphan, Some(&file_home_slash)),
        Path::new("/")
    );
}

#[cfg(unix)]
#[test]
fn resolve_existing_folder_target_handles_symlink_chains_and_cycles() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("cap-symlink-cycle");
    let base = tmp.path();
    let real_dir = base.join("real");
    fs::create_dir_all(&real_dir).expect("create real dir");
    let fallback_home = base.join("fallback");
    fs::create_dir_all(&fallback_home).expect("create fallback");

    // Valid 2-hop symlink chain to a directory.
    let hop1 = base.join("hop1");
    let hop2 = base.join("hop2");
    symlink(&real_dir, &hop1).expect("create hop1");
    symlink(&hop1, &hop2).expect("create hop2");
    assert_eq!(
        resolve_existing_folder_target(&hop2, Some(&fallback_home)),
        hop2
    );

    // Broken 2-hop symlink chain falls back to parent dir.
    let bhop1 = base.join("bhop1");
    let bhop2 = base.join("bhop2");
    symlink(base.join("gone"), &bhop1).expect("create bhop1");
    symlink(&bhop1, &bhop2).expect("create bhop2");
    assert_eq!(
        resolve_existing_folder_target(&bhop2, Some(&fallback_home)),
        base
    );

    // Self-referencing symlink cycle terminates cleanly and falls back to parent dir.
    let self_loop = base.join("self-loop");
    symlink(&self_loop, &self_loop).expect("create self loop");
    assert_eq!(
        resolve_existing_folder_target(&self_loop, Some(&fallback_home)),
        base
    );

    // Mutual symlink cycle terminates cleanly and falls back to parent dir.
    let cycle_a = base.join("cycle-a");
    let cycle_b = base.join("cycle-b");
    symlink(&cycle_b, &cycle_a).expect("create cycle_a");
    symlink(&cycle_a, &cycle_b).expect("create cycle_b");
    assert_eq!(
        resolve_existing_folder_target(&cycle_a, Some(&fallback_home)),
        base
    );
    assert_eq!(
        resolve_existing_folder_target(&cycle_a.join("child"), Some(&fallback_home)),
        base
    );
}
