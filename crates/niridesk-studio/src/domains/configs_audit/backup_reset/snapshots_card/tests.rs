//! Unit tests for `backup_reset::snapshots_card`.
//!
//! - **Owns**: Deterministic pure-Rust verification of `helpers.rs` sanitization, localization,
//!   reload warning formatting, overflow/truncation boundaries, single-language purity via
//!   `validate_single_language_copy`, and `validate_and_delete_snapshot_dir` traversal/symlink
//!   safety guards using RAII temporary directories.
//! - **Does NOT own**: Live GTK display-server tests, `card_build.rs`/`row_build.rs` widget
//!   lifecycles, or Niri IPC runtime execution.
//! - **Safety & fault-isolation boundaries**: Zero GTK display, zero `env::set_var`, zero
//!   hardcoded host paths; all filesystem tests operate inside scoped `TempDirGuard` sandboxes
//!   that clean up on drop even on panic.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

use super::helpers::{
    INITIAL_BACKUP_CAP, INITIAL_SNAPSHOT_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS,
    format_reload_warning_suffix, localize_snapshot_title, sanitize_snapshot_display,
    sanitize_snapshot_label, validate_and_delete_snapshot_dir,
};

type SnapshotTitleCase = (&'static str, usize, UiLocale, &'static str);
type ReloadSuffixCase = (Option<&'static str>, UiLocale, &'static str);

const EXPECTED_MAX_LABEL_CHARS: usize = 120;
const EXPECTED_MAX_ID_BYTES: usize = 128;
const ALL_LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars, sorted ascending.
const ALL_17_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode whitespace scalars (`is_whitespace() && !is_control()`), sorted ascending.
const UNICODE_NON_CONTROL_WS: [char; 19] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn chars_strictly_sorted(chars: &[char]) -> bool {
    let mut idx = 1;
    while idx < chars.len() {
        if (chars[idx] as u32) <= (chars[idx - 1] as u32) {
            return false;
        }
        idx += 1;
    }
    true
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn invisible_string() -> String {
    ALL_17_INVISIBLE_CHARS.iter().copied().collect()
}

fn make_meta(id: &str, label: String) -> ConfigSnapshotMeta {
    ConfigSnapshotMeta {
        id: id.to_string(),
        label,
        created_at_ms: 1_700_000_000_000,
        file_count: 3,
        snapshot_dir: PathBuf::from("nonexistent-snapshot"),
    }
}

/// RAII temporary directory rooted at `std::env::temp_dir()`, removed on drop even on panic.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-snapshots-card-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test sandbox");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_snapshot_fixture(root: &TempDirGuard, id: &str) -> (PathBuf, PathBuf) {
    let snaps_root = root.path().join("recovery-snapshots");
    let snap_dir = snaps_root.join(id);
    fs::create_dir_all(&snap_dir).expect("create snapshot fixture dir");
    fs::write(snap_dir.join("config.kdl"), "// fixture\n").expect("write fixture file");
    (snaps_root, snap_dir)
}

#[test]
fn module_constants_and_canonical_tables_hold_invariants() {
    const { assert!(INITIAL_SNAPSHOT_CAP == 12) };
    const { assert!(INITIAL_BACKUP_CAP == 40) };
    const { assert!(MAX_FETCH_BACKUPS == 1000) };
    const { assert!(INITIAL_BACKUP_CAP < MAX_FETCH_BACKUPS) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS == 240) };
    const { assert!(EXPECTED_MAX_LABEL_CHARS == 120) };
    const { assert!(EXPECTED_MAX_ID_BYTES == 128) };
    const { assert!(ALL_LOCALES.len() == 2) };
    const { assert!(ALL_17_INVISIBLE_CHARS.len() == 17) };
    const { assert!(chars_strictly_sorted(&ALL_17_INVISIBLE_CHARS)) };
    const { assert!(UNICODE_NON_CONTROL_WS.len() == 19) };
    const { assert!(chars_strictly_sorted(&UNICODE_NON_CONTROL_WS)) };
}

#[test]
fn sanitize_snapshot_label_strips_all_17_bidi_and_normalizes_whitespace() {
    let noise = invisible_string();
    let raw = format!(
        "  Before\t\n{noise}monitor\x00\x07\x1b\x7f   \u{00A0}\u{3000}tuning  "
    );
    assert_eq!(sanitize_snapshot_label(&raw, UiLocale::EnUs), "Before monitor tuning");
    assert_eq!(sanitize_snapshot_label(&raw, UiLocale::ZhCn), "Before monitor tuning");

    for ch in ALL_17_INVISIBLE_CHARS {
        assert_eq!(sanitize_snapshot_label(&format!("a{ch}b"), UiLocale::EnUs), "ab");
        assert_eq!(sanitize_snapshot_label(&ch.to_string(), UiLocale::ZhCn), "手动创建快照");
        assert_eq!(sanitize_snapshot_label(&ch.to_string(), UiLocale::EnUs), "Manual Snapshot");
    }

    for ws in UNICODE_NON_CONTROL_WS {
        let input = format!("{ws}left{ws}{ws}right{ws}");
        assert_eq!(
            sanitize_snapshot_label(&input, UiLocale::EnUs),
            "left right",
            "whitespace {ws:?} failed to collapse"
        );
    }

    let only_noise = format!(" \r\n\t{noise}\x00\x07\u{0085}\u{3000} ");
    for loc in ALL_LOCALES {
        let fallback = sanitize_snapshot_label(&only_noise, loc);
        assert_eq!(validate_single_language_copy(to_design_locale(loc), &fallback), Ok(()));
        assert_eq!(sanitize_snapshot_label("", loc), fallback);
    }
}

#[test]
fn sanitize_snapshot_label_c0_c1_controls_and_divergence_guard() {
    let mut count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        count += 1;
        let out = sanitize_snapshot_label(&format!("a{ch}b"), UiLocale::EnUs);
        // Whitespace controls (`\t`, `\n`, VT, FF, `\r`, NEL) collapse to `' '` just like
        // `niridesk_sys::text_sanitize::sanitize_single_line`; other controls are stripped.
        let expected =
            if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
                "a b"
            } else {
                "ab"
            };
        assert_eq!(out, expected, "control {ch:?} produced unexpected output");
    }
    assert_eq!(count, 65);
}

#[test]
fn sanitize_snapshot_label_caps_at_120_scalars_without_ellipsis() {
    let exact_ascii = "a".repeat(EXPECTED_MAX_LABEL_CHARS);
    assert_eq!(sanitize_snapshot_label(&exact_ascii, UiLocale::EnUs), exact_ascii);

    let over_ascii = "a".repeat(EXPECTED_MAX_LABEL_CHARS + 25);
    let capped_ascii = sanitize_snapshot_label(&over_ascii, UiLocale::EnUs);
    assert_eq!(capped_ascii.chars().count(), EXPECTED_MAX_LABEL_CHARS);
    assert!(!capped_ascii.ends_with('…'));

    let with_trailing_noise = format!("{exact_ascii}   \u{202E}\n\x07extra");
    assert_eq!(sanitize_snapshot_label(&with_trailing_noise, UiLocale::EnUs), exact_ascii);

    // Trailing space pushed at position 120 must be popped rather than stored.
    let space_at_cap = format!("{}   b", "x".repeat(EXPECTED_MAX_LABEL_CHARS - 1));
    let trimmed = sanitize_snapshot_label(&space_at_cap, UiLocale::EnUs);
    assert_eq!(trimmed.chars().count(), EXPECTED_MAX_LABEL_CHARS - 1);
    assert!(!trimmed.ends_with(' '));

    let long_cjk = "快".repeat(200);
    let capped_cjk = sanitize_snapshot_label(&long_cjk, UiLocale::ZhCn);
    assert_eq!(capped_cjk.chars().count(), EXPECTED_MAX_LABEL_CHARS);
    assert!(!capped_cjk.ends_with('…'));

    let long_emoji = "📸".repeat(150);
    let capped_emoji = sanitize_snapshot_label(&long_emoji, UiLocale::EnUs);
    assert_eq!(capped_emoji.chars().count(), EXPECTED_MAX_LABEL_CHARS);
}

#[test]
fn sanitize_snapshot_display_handles_bidi_controls_whitespace_and_ellipsis() {
    let noise = invisible_string();
    let raw = format!("  foo\r\n{noise}bar\t\x1b\x7f\u{000B}\u{000C}\u{0085}  baz  ");
    assert_eq!(sanitize_snapshot_display(&raw, 64), "foo bar baz");
    assert_eq!(sanitize_snapshot_display(&raw, 0), "");
    assert_eq!(sanitize_snapshot_display("hello world", 7), "hello…");
    assert_eq!(sanitize_snapshot_display("hello world", 6), "hello…");
    assert_eq!(sanitize_snapshot_display("hello world", 11), "hello world");
    assert_eq!(sanitize_snapshot_display("hello world", 10), "hello wor…");
    assert_eq!(sanitize_snapshot_display("hello\u{200B}", 5), "hello");
    assert_eq!(sanitize_snapshot_display("a", 1), "a");
    assert_eq!(sanitize_snapshot_display("ab", 1), "…");
    assert_eq!(sanitize_snapshot_display("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_snapshot_display("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_snapshot_display(&format!(" {noise}\r\n\t\x00 "), 32), "");

    let unicode_ws: String = UNICODE_NON_CONTROL_WS.iter().copied().collect();
    assert_eq!(
        sanitize_snapshot_display(&format!("{unicode_ws}one{unicode_ws}two{unicode_ws}"), 32),
        "one two"
    );

    // Exhaustive C0/DEL/C1 check confirming whitespace-first behavior on display sanitizer.
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_snapshot_display(&format!("a{ch}b"), 8), expected, "{ch:?}");
    }
}

#[test]
fn localize_snapshot_title_handles_hostile_labels_purity_and_idx_overflow() {
    let cases: [SnapshotTitleCase; 6] = [
        ("  pre-edit\u{202E}\r\n\x07now  ", 0, UiLocale::EnUs, "pre-edit now"),
        ("  pre-edit\u{202E}\r\n\x07now  ", 0, UiLocale::ZhCn, "配置恢复快照 #01"),
        ("调整显示器刷新率", 1, UiLocale::ZhCn, "调整显示器刷新率"),
        ("调整显示器刷新率", 1, UiLocale::EnUs, "Recovery Snapshot #02"),
        ("\u{200B}\u{FEFF}\x00\x1b\n\t", 2, UiLocale::EnUs, "Recovery Snapshot #03"),
        ("\u{200B}\u{FEFF}\x00\x1b\n\t", 2, UiLocale::ZhCn, "配置恢复快照 #03"),
    ];
    for (raw_label, idx, loc, expected) in cases {
        let meta = make_meta("manual-01", raw_label.to_string());
        let actual = localize_snapshot_title(&meta, idx, loc);
        assert_eq!(actual, expected, "case ({raw_label:?}, {idx}, {loc:?})");
        assert_eq!(validate_single_language_copy(to_design_locale(loc), &actual), Ok(()));
    }

    // Bilingual label in ZhCn / mixed CJK+ASCII in EnUs must fall back to pure copy.
    let mixed = make_meta("manual-02", "配置 · Restore now".to_string());
    assert_eq!(localize_snapshot_title(&mixed, 9, UiLocale::ZhCn), "配置恢复快照 #10");
    assert_eq!(localize_snapshot_title(&mixed, 9, UiLocale::EnUs), "Recovery Snapshot #10");

    // Overflow guard: `idx.saturating_add(1)` must not panic on `usize::MAX`.
    let empty = make_meta("manual-03", String::new());
    let zh_max = localize_snapshot_title(&empty, usize::MAX, UiLocale::ZhCn);
    let en_max = localize_snapshot_title(&empty, usize::MAX, UiLocale::EnUs);
    assert_eq!(zh_max, format!("配置恢复快照 #{}", usize::MAX));
    assert_eq!(en_max, format!("Recovery Snapshot #{}", usize::MAX));
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh_max), Ok(()));
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en_max), Ok(()));

    // Exact 120-char boundary and overlong ellipsis truncation.
    let exact = make_meta("manual-04", "a".repeat(EXPECTED_MAX_LABEL_CHARS));
    assert_eq!(localize_snapshot_title(&exact, 0, UiLocale::EnUs).chars().count(), 120);
    assert!(!localize_snapshot_title(&exact, 0, UiLocale::EnUs).ends_with('…'));

    let over = make_meta("manual-05", "a".repeat(EXPECTED_MAX_LABEL_CHARS + 80));
    let titled = localize_snapshot_title(&over, 0, UiLocale::EnUs);
    assert_eq!(titled.chars().count(), EXPECTED_MAX_LABEL_CHARS);
    assert!(titled.ends_with('…'));
}

#[test]
fn format_reload_warning_suffix_sanitizes_bounds_and_checks_purity() {
    let noise = invisible_string();
    let cases: [ReloadSuffixCase; 6] = [
        (None, UiLocale::ZhCn, ""),
        (None, UiLocale::EnUs, ""),
        (Some(""), UiLocale::EnUs, " (but Niri reload failed)"),
        (Some(""), UiLocale::ZhCn, "（但 Niri 重载失败）"),
        (Some("timeout"), UiLocale::EnUs, " (but Niri reload failed: timeout)"),
        (Some("超时"), UiLocale::ZhCn, "（但 Niri 重载失败：超时）"),
    ];
    for (err, loc, expected) in cases {
        let actual = format_reload_warning_suffix(err, loc);
        assert_eq!(actual, expected);
        if !actual.is_empty() {
            assert_eq!(validate_single_language_copy(to_design_locale(loc), &actual), Ok(()));
        }
    }

    let dirty = format!("line1\n{noise}\x1bline2\x07\u{0085}line3");
    assert_eq!(
        format_reload_warning_suffix(Some(&dirty), UiLocale::EnUs),
        " (but Niri reload failed: line1 line2 line3)"
    );
    assert_eq!(
        format_reload_warning_suffix(Some(&dirty), UiLocale::ZhCn),
        "（但 Niri 重载失败：line1 line2 line3）"
    );

    let only_noise = format!("{noise}\r\n\t\x00\x7f\u{0085}\u{3000}");
    assert_eq!(format_reload_warning_suffix(Some(&only_noise), UiLocale::EnUs), " (but Niri reload failed)");
    assert_eq!(format_reload_warning_suffix(Some(&only_noise), UiLocale::ZhCn), "（但 Niri 重载失败）");

    let exact_err = "e".repeat(MAX_SNAPSHOT_ERROR_CHARS);
    let exact_en = format_reload_warning_suffix(Some(&exact_err), UiLocale::EnUs);
    assert!(!exact_en.contains('…'));
    assert!(exact_en.contains(&exact_err));

    let over_err = "错".repeat(MAX_SNAPSHOT_ERROR_CHARS + 50);
    let over_zh = format_reload_warning_suffix(Some(&over_err), UiLocale::ZhCn);
    assert!(over_zh.contains('…'));
    let inner = over_zh
        .strip_prefix("（但 Niri 重载失败：")
        .and_then(|s| s.strip_suffix('）'))
        .expect("zh suffix wrapper");
    assert_eq!(inner.chars().count(), MAX_SNAPSHOT_ERROR_CHARS);
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &over_zh), Ok(()));
}

#[test]
fn delete_guard_rejects_invalid_identifiers_exhaustively() {
    let dummy = Path::new("nonexistent-state-root");
    let invalid_ids = [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "manual\0id",
        "../escape",
        "./manual",
        "manual/",
        "manual\\",
    ];
    for id in invalid_ids {
        assert!(
            validate_and_delete_snapshot_dir(dummy, id, dummy).is_err(),
            "expected rejection for id {id:?}"
        );
    }

    for ch in ALL_17_INVISIBLE_CHARS {
        let bad_id = format!("manual{ch}01");
        assert!(validate_and_delete_snapshot_dir(dummy, &bad_id, dummy).is_err(), "bidi {ch:?}");
    }

    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let bad_id = format!("manual{ch}01");
        assert!(validate_and_delete_snapshot_dir(dummy, &bad_id, dummy).is_err(), "ctrl {ch:?}");
    }

    // `snapshot_id.len() > 128` enforces UTF-8 byte length (43 * 3 = 129 bytes > 128).
    let over_ascii = "a".repeat(EXPECTED_MAX_ID_BYTES + 1);
    let over_cjk = "快".repeat(43);
    assert_eq!(over_cjk.len(), 129);
    assert!(validate_and_delete_snapshot_dir(dummy, &over_ascii, dummy).is_err());
    assert!(validate_and_delete_snapshot_dir(dummy, &over_cjk, dummy).is_err());
}

#[test]
fn delete_guard_allows_valid_dirs_double_dot_and_exact_128_byte_id() {
    let sandbox = TempDirGuard::new("valid-delete");
    let (_snaps_root, keep_dir) = create_snapshot_fixture(&sandbox, "keep-01");
    let (_, target_dir) = create_snapshot_fixture(&sandbox, "manual-01");

    validate_and_delete_snapshot_dir(sandbox.path(), "manual-01", &target_dir)
        .expect("valid snapshot deletion");
    assert!(!target_dir.exists());
    assert!(keep_dir.exists(), "sibling snapshot must stay untouched");

    // Benign double-dot identifier is allowed.
    let (_, ddot_dir) = create_snapshot_fixture(&sandbox, "snap..01");
    validate_and_delete_snapshot_dir(sandbox.path(), "snap..01", &ddot_dir)
        .expect("benign double-dot snapshot deletion");
    assert!(!ddot_dir.exists());

    // Exact 128-byte UTF-8 ID is allowed.
    let max_id = "s".repeat(EXPECTED_MAX_ID_BYTES);
    let (_, max_dir) = create_snapshot_fixture(&sandbox, &max_id);
    validate_and_delete_snapshot_dir(sandbox.path(), &max_id, &max_dir)
        .expect("128-byte snapshot ID deletion");
    assert!(!max_dir.exists());

    // Trailing `/` and `/.` on a real snapshot directory still delete only that directory.
    let (_, slash_dir) = create_snapshot_fixture(&sandbox, "slash-01");
    let with_slash_dot = PathBuf::from(format!("{}/./", slash_dir.display()));
    validate_and_delete_snapshot_dir(sandbox.path(), "slash-01", &with_slash_dot)
        .expect("real dir with trailing /./ should delete cleanly");
    assert!(!slash_dir.exists());
    assert!(keep_dir.exists());
}

#[test]
fn delete_guard_rejects_wrong_parent_mismatch_and_non_directory() {
    let sandbox = TempDirGuard::new("boundary-reject");
    let (_snaps_root, valid_dir) = create_snapshot_fixture(&sandbox, "real-id");

    // Folder name mismatch vs snapshot_id.
    assert!(validate_and_delete_snapshot_dir(sandbox.path(), "other-id", &valid_dir).is_err());
    assert!(valid_dir.exists());

    // Direct child of state_root (missing `recovery-snapshots` parent).
    let wrong_parent = sandbox.path().join("outside-snap");
    fs::create_dir_all(&wrong_parent).expect("create wrong-parent dir");
    assert!(validate_and_delete_snapshot_dir(sandbox.path(), "outside-snap", &wrong_parent).is_err());
    assert!(wrong_parent.exists());

    // Deeply nested grandchild under a valid snapshot.
    let nested = valid_dir.join("child-id");
    fs::create_dir_all(&nested).expect("create nested dir");
    assert!(validate_and_delete_snapshot_dir(sandbox.path(), "child-id", &nested).is_err());
    assert!(nested.exists());

    // Regular file inside `recovery-snapshots` must be rejected.
    let file_path = sandbox.path().join("recovery-snapshots").join("not-a-dir");
    fs::write(&file_path, "plain file").expect("write regular file");
    assert!(validate_and_delete_snapshot_dir(sandbox.path(), "not-a-dir", &file_path).is_err());
    assert!(file_path.exists());

    // Missing recovery-snapshots root.
    let bare = TempDirGuard::new("bare-root");
    assert!(validate_and_delete_snapshot_dir(bare.path(), "snap-01", &valid_dir).is_err());
}

#[cfg(unix)]
#[test]
fn delete_guard_rejects_symlinked_snapshot_trailing_dot_and_symlinked_root() {
    use std::os::unix::fs::symlink;

    let sandbox = TempDirGuard::new("symlink-guard");
    let (snaps_root, real_sibling) = create_snapshot_fixture(&sandbox, "victim-01");
    let link_path = snaps_root.join("alias-01");
    symlink(&real_sibling, &link_path).expect("create snapshot symlink");

    // Plain symlink, trailing `/`, trailing `/.`, and repeated `/./.` must all be refused.
    for suffix in ["", "/", "/.", "/./", "/./."] {
        let candidate = PathBuf::from(format!("{}{suffix}", link_path.display()));
        assert!(
            validate_and_delete_snapshot_dir(sandbox.path(), "alias-01", &candidate).is_err(),
            "symlink candidate {candidate:?} must be rejected"
        );
    }
    assert!(real_sibling.exists(), "symlink target must remain intact");
    assert!(fs::symlink_metadata(&link_path).is_ok());

    // Dangling symlink must be rejected.
    let dangling = snaps_root.join("dangling-01");
    symlink(sandbox.path().join("does-not-exist"), &dangling).expect("create dangling symlink");
    assert!(validate_and_delete_snapshot_dir(sandbox.path(), "dangling-01", &dangling).is_err());

    // Symlinked `recovery-snapshots` root must be rejected even when leaf is a real dir.
    let external = TempDirGuard::new("external-root");
    let ext_snap = external.path().join("ext-01");
    fs::create_dir_all(&ext_snap).expect("create external snapshot dir");
    let fake_state = TempDirGuard::new("fake-state");
    symlink(external.path(), fake_state.path().join("recovery-snapshots"))
        .expect("symlink recovery-snapshots root");
    let aliased_leaf = fake_state.path().join("recovery-snapshots").join("ext-01");
    assert!(validate_and_delete_snapshot_dir(fake_state.path(), "ext-01", &aliased_leaf).is_err());
    assert!(ext_snap.exists(), "external snapshot behind symlinked root must survive");
}
