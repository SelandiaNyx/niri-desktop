//! Unit tests for `configs_audit::backup_reset` covering portable bundle copy, snapshot title
//! localization, reload-warning formatting, display sanitization, and snapshot deletion guards.
//!
//! - **Owns**: Deterministic, display-free pure-Rust edge-case tests without hardcoded host paths,
//!   `env::set_var`, or a live GTK display.
//! - **Does NOT own**: Live GTK file dialogs or `niridesk-sys` archive I/O tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigSnapshotMeta, PortableFileCategory};

use super::portable_bundle::{format_bundle_category_badge, format_bundle_preview_summary};
use super::snapshots_card::{
    INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS, format_reload_warning_suffix,
    localize_snapshot_title, sanitize_snapshot_display, validate_and_delete_snapshot_dir,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type CategoryBadgeCase = (Option<PortableFileCategory>, &'static str, &'static str);
type ByteUnitCase = (u64, &'static str);

const ALL_17_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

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

fn setup_snapshot_tree(prefix: &str) -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new(prefix);
    let state_root = tmp.path().join("state");
    let snaps_root = state_root.join("recovery-snapshots");
    fs::create_dir_all(&snaps_root).expect("create recovery-snapshots dir");
    (tmp, state_root, snaps_root)
}

fn make_snapshot_meta(label: String) -> ConfigSnapshotMeta {
    ConfigSnapshotMeta {
        id: "manual-01".to_string(),
        label,
        created_at_ms: 1_700_000_000_000,
        file_count: 4,
        snapshot_dir: PathBuf::from("recovery-snapshots/manual-01"),
    }
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control/bidi char in {text:?}"
    );
}

#[test]
fn backup_reset_constants_satisfy_bounds() {
    const { assert!(INITIAL_BACKUP_CAP > 0) };
    const { assert!(MAX_FETCH_BACKUPS >= INITIAL_BACKUP_CAP) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS >= 80) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS <= 512) };
    const { assert!(ALL_17_INVISIBLE_CHARS.len() == 17) };
}

#[test]
fn portable_bundle_ui_copy_passes_strict_single_language_audit() {
    let category_cases: [CategoryBadgeCase; 4] = [
        (Some(PortableFileCategory::NiriConfig), "Niri 配置", "Niri KDL"),
        (
            Some(PortableFileCategory::DesktopConfig),
            "桌面偏好",
            "Desktop Config",
        ),
        (
            Some(PortableFileCategory::NiriDeskState),
            "系统状态",
            "Studio State",
        ),
        (None, "清单文件", "Manifest"),
    ];

    for loc in UiLocale::ALL {
        for (cat, zh_expected, en_expected) in category_cases {
            let badge = format_bundle_category_badge(cat, loc);
            assert_eq!(badge, if loc.is_zh() { zh_expected } else { en_expected });
            validate_single_language_copy(loc, badge).unwrap();
            assert_no_control_or_bidi(badge);
        }
        for has_kdl in [true, false] {
            let summary = format_bundle_preview_summary(12, 48_120, has_kdl, loc);
            validate_single_language_copy(loc, &summary).unwrap();
            assert_no_control_or_bidi(&summary);
            assert_eq!(summary.contains("KDL"), has_kdl);
        }
        for static_copy in [
            tr(loc, "跨机便携迁移包与恢复", "Portable Machine Migration Bundle"),
            tr(
                loc,
                "将可移植的用户级 Niri 模块、环境变量与桌面偏好打包为 tar.gz 迁移包（严格排除显示器、显卡渲染守护、隐私数据库与 /etc 主机配置），支持安全预览与校验后事务导入。",
                "Export portable user-level Niri, env, and desktop configs into a .tar.gz bundle (strictly excluding display/render guards, secrets, and /etc), with tar-slip-safe preview and KDL-validated import.",
            ),
            tr(loc, "导出 tar.gz 迁移包", "Export .tar.gz Bundle"),
            tr(loc, "选择并预览迁移包", "Choose & Preview Bundle"),
            tr(loc, "确认事务性导入", "Apply Transactional Import"),
        ] {
            validate_single_language_copy(loc, static_copy).unwrap();
            assert_no_control_or_bidi(static_copy);
        }
    }
}

#[test]
fn portable_bundle_preview_summary_handles_edge_counts_and_byte_boundaries() {
    let byte_cases: [ByteUnitCase; 6] = [
        (0, "0B"),
        (1_023, "1023B"),
        (1_024, "1KiB"),
        (1_024 * 1_024 - 1, "1.0MiB"),
        (1_024 * 1_024 * 1_024, "1.00GiB"),
        (u64::MAX, "16777216.00TiB"),
    ];

    for loc in UiLocale::ALL {
        for count in [0_usize, 1, 9_999] {
            for (bytes, expected_token) in byte_cases {
                for has_kdl in [false, true] {
                    let msg = format_bundle_preview_summary(count, bytes, has_kdl, loc);
                    validate_single_language_copy(loc, &msg).unwrap();
                    assert_no_control_or_bidi(&msg);
                    assert!(msg.contains(&count.to_string()), "missing count in {msg:?}");
                    assert!(
                        msg.contains(expected_token),
                        "expected {expected_token:?} in {msg:?}"
                    );
                    assert_eq!(msg.contains("KDL"), has_kdl, "has_kdl mismatch in {msg:?}");
                }
            }
        }
    }
}

#[test]
fn snapshot_delete_guard_rejects_traversal_symlinks_and_escapes() {
    let (tmp, state_root, snaps_root) = setup_snapshot_tree("snap-guard");
    let valid_snap = snaps_root.join("manual-01");
    let sibling_snap = snaps_root.join("manual-02");
    let outside_dir = tmp.path().join("outside-dir");
    fs::create_dir_all(&valid_snap).unwrap();
    fs::create_dir_all(&sibling_snap).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    // Reject traversal / invalid IDs.
    assert!(validate_and_delete_snapshot_dir(&state_root, "../outside-dir", &outside_dir).is_err());
    assert!(validate_and_delete_snapshot_dir(&state_root, "a/b", &valid_snap).is_err());
    assert!(validate_and_delete_snapshot_dir(&state_root, "", &valid_snap).is_err());
    // Reject mismatched directory name.
    assert!(validate_and_delete_snapshot_dir(&state_root, "other-id", &valid_snap).is_err());
    // Reject directory outside `recovery-snapshots`.
    assert!(validate_and_delete_snapshot_dir(&state_root, "outside-dir", &outside_dir).is_err());

    // Reject symlinks pointing outside OR inside `recovery-snapshots`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let link_out = snaps_root.join("link-out");
        symlink(&outside_dir, &link_out).unwrap();
        assert!(validate_and_delete_snapshot_dir(&state_root, "link-out", &link_out).is_err());
        assert!(outside_dir.is_dir());
        let _ = fs::remove_file(&link_out);

        let link_sibling = snaps_root.join("link-sibling");
        symlink(&sibling_snap, &link_sibling).unwrap();
        assert!(
            validate_and_delete_snapshot_dir(&state_root, "link-sibling", &link_sibling).is_err()
        );
        // Trailing `/` and `/.` (including repeated variants) must not bypass `is_symlink()`.
        for suffix in ["/", "/.", "/./", "//.//."] {
            let suffixed = PathBuf::from(format!("{}{suffix}", link_sibling.display()));
            assert!(
                validate_and_delete_snapshot_dir(&state_root, "link-sibling", &suffixed).is_err(),
                "expected rejection for {suffixed:?}"
            );
            assert!(
                validate_and_delete_snapshot_dir(&state_root, "manual-02", &suffixed).is_err(),
                "expected rejection for sibling-spoofed {suffixed:?}"
            );
        }
        assert!(sibling_snap.is_dir());
        let _ = fs::remove_file(&link_sibling);

        let broken_link = snaps_root.join("broken-link");
        symlink(tmp.path().join("missing-target"), &broken_link).unwrap();
        assert!(validate_and_delete_snapshot_dir(&state_root, "broken-link", &broken_link).is_err());
        let _ = fs::remove_file(&broken_link);
    }

    // Accept legitimate child directory under `<state_root>/recovery-snapshots/<id>` and preserve sibling.
    assert!(validate_and_delete_snapshot_dir(&state_root, "manual-01", &valid_snap).is_ok());
    assert!(!valid_snap.exists());
    assert!(sibling_snap.is_dir());
}

#[test]
fn snapshot_delete_guard_rejects_invalid_and_overlong_identifiers() {
    let (_tmp, state_root, snaps_root) = setup_snapshot_tree("snap-bad-ids");
    let valid_snap = snaps_root.join("manual-01");
    fs::create_dir_all(&valid_snap).unwrap();

    let too_long_ascii = "a".repeat(129);
    let too_long_utf8 = "快".repeat(43); // 129 UTF-8 bytes
    let mut bad_ids = vec![
        String::new(),
        ".".to_string(),
        "..".to_string(),
        "sub/snap".to_string(),
        "sub\\snap".to_string(),
        "nul\0id".to_string(),
        "bell\x07id".to_string(),
        "esc\x1bid".to_string(),
        "del\x7fid".to_string(),
        "nel\u{0085}id".to_string(),
        "apc\u{009F}id".to_string(),
        too_long_ascii,
        too_long_utf8,
    ];
    for ch in ALL_17_INVISIBLE_CHARS {
        bad_ids.push(format!("manual{ch}01"));
    }

    for bad_id in &bad_ids {
        assert!(
            validate_and_delete_snapshot_dir(&state_root, bad_id, &valid_snap).is_err(),
            "expected rejection for id {bad_id:?}"
        );
    }
    assert!(valid_snap.is_dir());
}

#[test]
fn snapshot_delete_guard_accepts_boundary_and_unicode_ids_recursively() {
    let (_tmp, state_root, snaps_root) = setup_snapshot_tree("snap-boundary");
    let exact_128 = "s".repeat(128);
    let unicode_126 = "快".repeat(42); // 42 * 3 = 126 UTF-8 bytes
    let spaced_id = "manual snap 01";
    let double_dot_id = "snap..01";
    let keeper_id = "keep-intact";
    let keeper_dir = snaps_root.join(keeper_id);
    fs::create_dir_all(&keeper_dir).unwrap();

    for id in [exact_128.as_str(), unicode_126.as_str(), spaced_id, double_dot_id] {
        let dir = snaps_root.join(id);
        let nested = dir.join("conf");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("sample.kdl"), "layout {}\n").unwrap();
        assert!(
            validate_and_delete_snapshot_dir(&state_root, id, &dir).is_ok(),
            "expected valid deletion for id {id:?}"
        );
        assert!(!dir.exists());
    }
    assert!(keeper_dir.is_dir());
}

#[test]
fn snapshot_delete_guard_rejects_missing_roots_regular_files_and_case_mismatch() {
    let (tmp, state_root, snaps_root) = setup_snapshot_tree("snap-fs-shapes");

    // Nonexistent state root.
    let missing_state = tmp.path().join("no-state");
    assert!(
        validate_and_delete_snapshot_dir(&missing_state, "manual-01", &snaps_root.join("manual-01"))
            .is_err()
    );

    // Regular file used as state root.
    let file_state = tmp.path().join("state-file");
    fs::write(&file_state, "not-a-dir").unwrap();
    assert!(
        validate_and_delete_snapshot_dir(&file_state, "manual-01", &snaps_root.join("manual-01"))
            .is_err()
    );

    // Missing `recovery-snapshots` subdirectory under an existing state root.
    let bare_state = tmp.path().join("bare-state");
    fs::create_dir_all(&bare_state).unwrap();
    assert!(
        validate_and_delete_snapshot_dir(&bare_state, "manual-01", &bare_state.join("manual-01"))
            .is_err()
    );

    // Regular file masquerading as a snapshot inside `recovery-snapshots`.
    let fake_snap_file = snaps_root.join("file-snap");
    fs::write(&fake_snap_file, "nope").unwrap();
    assert!(validate_and_delete_snapshot_dir(&state_root, "file-snap", &fake_snap_file).is_err());
    assert!(fake_snap_file.is_file());

    // Exact filename match is case-sensitive on POSIX.
    let lower_dir = snaps_root.join("manual-01");
    fs::create_dir_all(&lower_dir).unwrap();
    assert!(validate_and_delete_snapshot_dir(&state_root, "Manual-01", &lower_dir).is_err());
    assert!(lower_dir.is_dir());

    // Nonexistent snapshot directory under a valid parent.
    let missing_snap = snaps_root.join("ghost-01");
    assert!(validate_and_delete_snapshot_dir(&state_root, "ghost-01", &missing_snap).is_err());

    // Symlinked or regular-file `recovery-snapshots` root must be rejected before canonicalizing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let escaped_state = tmp.path().join("escaped-state");
        let escaped_target = tmp.path().join("real-target");
        let escaped_snap = escaped_target.join("manual-01");
        fs::create_dir_all(&escaped_state).unwrap();
        fs::create_dir_all(&escaped_snap).unwrap();
        symlink(&escaped_target, escaped_state.join("recovery-snapshots")).unwrap();
        assert!(
            validate_and_delete_snapshot_dir(
                &escaped_state,
                "manual-01",
                &escaped_state.join("recovery-snapshots").join("manual-01"),
            )
            .is_err()
        );
        assert!(escaped_snap.is_dir());

        let internal_state = tmp.path().join("internal-symlink-state");
        let internal_target = internal_state.join("alt-snaps");
        let internal_snap = internal_target.join("manual-01");
        fs::create_dir_all(&internal_snap).unwrap();
        symlink(&internal_target, internal_state.join("recovery-snapshots")).unwrap();
        assert!(
            validate_and_delete_snapshot_dir(
                &internal_state,
                "manual-01",
                &internal_state.join("recovery-snapshots").join("manual-01"),
            )
            .is_err()
        );
        assert!(internal_snap.is_dir());
    }

    let file_root_state = tmp.path().join("file-snaps-root-state");
    fs::create_dir_all(&file_root_state).unwrap();
    fs::write(file_root_state.join("recovery-snapshots"), "not-a-dir").unwrap();
    assert!(
        validate_and_delete_snapshot_dir(
            &file_root_state,
            "manual-01",
            &file_root_state.join("recovery-snapshots").join("manual-01"),
        )
        .is_err()
    );
}

#[test]
fn localize_snapshot_title_handles_indices_locales_bidi_and_truncation() {
    let zh_meta = make_snapshot_meta("多屏高刷调优前".to_string());
    assert_eq!(
        localize_snapshot_title(&zh_meta, 0, UiLocale::ZhCn),
        "多屏高刷调优前"
    );
    assert_eq!(
        localize_snapshot_title(&zh_meta, 0, UiLocale::EnUs),
        "Recovery Snapshot #01"
    );

    let en_meta = make_snapshot_meta("Before monitor tuning".to_string());
    assert_eq!(
        localize_snapshot_title(&en_meta, 8, UiLocale::EnUs),
        "Before monitor tuning"
    );
    assert_eq!(
        localize_snapshot_title(&en_meta, 8, UiLocale::ZhCn),
        "配置恢复快照 #09"
    );

    // Noise-only label falls back with zero-padded 2-digit numbers up to 99, then natural width.
    let noise_str: String = ALL_17_INVISIBLE_CHARS.iter().collect();
    let noise = make_snapshot_meta(format!(" \r\n\t{noise_str}\x00\x1b "));
    assert_eq!(
        localize_snapshot_title(&noise, 9, UiLocale::EnUs),
        "Recovery Snapshot #10"
    );
    assert_eq!(
        localize_snapshot_title(&noise, 99, UiLocale::ZhCn),
        "配置恢复快照 #100"
    );
    assert_eq!(
        localize_snapshot_title(&noise, usize::MAX, UiLocale::EnUs),
        format!("Recovery Snapshot #{}", usize::MAX)
    );
    assert_eq!(
        localize_snapshot_title(&noise, usize::MAX, UiLocale::ZhCn),
        format!("配置恢复快照 #{}", usize::MAX)
    );

    // Overlong label caps at 120 Unicode scalars with trailing ellipsis.
    let over_zh = make_snapshot_meta("快照".repeat(90));
    let titled_zh = localize_snapshot_title(&over_zh, 0, UiLocale::ZhCn);
    assert_eq!(titled_zh.chars().count(), 120);
    assert!(titled_zh.ends_with('…'));
    validate_single_language_copy(UiLocale::ZhCn, &titled_zh).unwrap();
}

#[test]
fn reload_warning_suffix_and_display_sanitizer_handle_boundaries() {
    assert_eq!(format_reload_warning_suffix(None, UiLocale::ZhCn), "");
    assert_eq!(format_reload_warning_suffix(None, UiLocale::EnUs), "");

    let noise_str: String = ALL_17_INVISIBLE_CHARS.iter().collect();
    let empty_noise = format!(" \r\n\t{noise_str}\x00\x07\x1b ");
    assert_eq!(
        format_reload_warning_suffix(Some(&empty_noise), UiLocale::ZhCn),
        "（但 Niri 重载失败）"
    );
    assert_eq!(
        format_reload_warning_suffix(Some(&empty_noise), UiLocale::EnUs),
        " (but Niri reload failed)"
    );

    let dirty = format!("syntax\r\n{noise_str}\x1berror\tline\x7f5");
    assert_eq!(
        format_reload_warning_suffix(Some(&dirty), UiLocale::EnUs),
        " (but Niri reload failed: syntax error line5)"
    );
    assert_eq!(
        format_reload_warning_suffix(Some(&dirty), UiLocale::ZhCn),
        "（但 Niri 重载失败：syntax error line5）"
    );

    let overlong = "x".repeat(MAX_SNAPSHOT_ERROR_CHARS + 60);
    for loc in UiLocale::ALL {
        let suffix = format_reload_warning_suffix(Some(&overlong), loc);
        assert_no_control_or_bidi(&suffix);
        assert!(suffix.contains('…'));
    }

    assert_eq!(sanitize_snapshot_display("abc", 0), "");
    assert_eq!(sanitize_snapshot_display("ab", 1), "…");
    assert_eq!(sanitize_snapshot_display("a", 1), "a");
    assert_eq!(sanitize_snapshot_display("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_snapshot_display("alpha\u{200B} ", 5), "alpha");
}
