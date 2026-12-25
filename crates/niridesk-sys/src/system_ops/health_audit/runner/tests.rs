//! Focused unit tests for `health_audit::runner` hardening (Bidi/whitespace sanitization,
//! bounded `O_NONBLOCK` proc/sysfs reads without `O_NOFOLLOW`, `.take(MAX)` after `.filter_map`,
//! and strict-absolute root path gating).

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::super::super::current_unix_ms;
use super::super::types_and_guards::{AuditSeverity, HealthAuditItem};
use super::run_seven_layer_health_audit_with_roots;
use super::sanitize_and_io::{
    MAX_AUDIT_TEXT_CHARS, MAX_PROC_LINES, is_strict_absolute_path, parse_btrfs_async_discard,
    parse_swappiness, parse_zram_active, read_proc_or_sysfs_bounded, sanitize_audit_item,
    sanitize_audit_text,
};

#[test]
fn sanitize_audit_text_and_bounded_proc_parsers_enforce_bidi_whitespace_and_caps() {
    // Bidi overrides/isolates/zero-width marks and control chars are stripped while whitespace
    // collapses BEFORE `is_control()` so `\t`/`\n`/`\r` turn into spaces instead of gluing tokens.
    let poisoned = "\u{FEFF}KDL\t\u{202E}validation\n\r\u{2066}failed\x07\x1B:\u{200B} line\u{061C} 3  ";
    assert_eq!(
        sanitize_audit_text(poisoned, MAX_AUDIT_TEXT_CHARS),
        "KDL validation failed: line 3"
    );
    assert_eq!(sanitize_audit_text("hello world", 5), "hello");

    let item = sanitize_audit_item(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储\n维护".to_string(),
        layer_en: "Storage\tMaintenance".to_string(),
        title_zh: "透明大页\u{202E}".to_string(),
        title_en: "ZRAM, THP & .pacnew Maintenance".to_string(),
        severity: AuditSeverity::Warn,
        detail_zh: "ZRAM：已激活".to_string(),
        detail_en: "ZRAM: active, THP: always, pending .pacnew/.pacsave: 0\u{202E}".to_string(),
        hint_zh: String::new(),
        hint_en: "fix\nTHP\tnow".to_string(),
    });
    assert_eq!(item.layer_en, "Storage Maintenance");
    assert_eq!(item.detail_en, "ZRAM: active, THP: always, pending .pacnew/.pacsave: 0");
    assert_eq!(item.hint_en, "fix THP now");
    assert!(!item.title_zh.contains('\u{202E}'));

    // Blank/header lines must NOT consume MAX_PROC_LINES before valid entries (`.take` after `.filter_map`).
    let mut swaps = String::from("Filename\t\tType\t\tSize\tUsed\tPriority\n");
    for _ in 0..MAX_PROC_LINES + 50 {
        swaps.push('\n');
    }
    swaps.push_str("/dev/zram0 partition 8388604 0 100\n");
    assert!(parse_zram_active(&swaps));

    let mut mounts = String::new();
    for i in 0..MAX_PROC_LINES + 50 {
        mounts.push_str(&format!("tmpfs /tmp/m{i} tmpfs rw,nosuid 0 0\n"));
    }
    mounts.push_str("/dev/nvme0n1p2 / btrfs rw,relatime,discard=async 0 0\n");
    assert!(parse_btrfs_async_discard(&mounts));

    // Exact option match avoids false-positives on `nodiscard=async` or mountpoint text.
    assert!(!parse_btrfs_async_discard(
        "/dev/sda1 /mnt/btrfs ext4 rw,discard=async 0 0\n/dev/sdb1 / btrfs rw,nodiscard=async 0 0\n"
    ));

    // `vm.swappiness` bounds check (0..=200).
    assert_eq!(parse_swappiness("100\n"), 100);
    assert_eq!(parse_swappiness("999\n"), 60);
    assert_eq!(parse_swappiness("bad\n"), 60);

    // Bounded O_NONBLOCK reader follows symlinks (no O_NOFOLLOW) and enforces byte cap.
    let tmp = env::temp_dir().join(format!(
        "niridesk-runner-io-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    assert!(fs::create_dir_all(&tmp).is_ok());
    let real_file = tmp.join("real.txt");
    let link_file = tmp.join("link.txt");
    assert!(fs::write(&real_file, "ok-content").is_ok());
    assert!(symlink(&real_file, &link_file).is_ok());

    assert_eq!(
        read_proc_or_sysfs_bounded(&link_file, 64).as_deref(),
        Some("ok-content")
    );
    assert!(read_proc_or_sysfs_bounded(&link_file, 4).is_none());
    assert!(read_proc_or_sysfs_bounded(&tmp, 64).is_none());

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn strict_absolute_paths_and_audit_roots_guard_relative_inputs() {
    assert!(is_strict_absolute_path(Path::new("/etc")));
    assert!(!is_strict_absolute_path(Path::new("")));
    assert!(!is_strict_absolute_path(Path::new("relative/xdg")));
    assert!(!is_strict_absolute_path(Path::new("./niri")));
    assert!(!is_strict_absolute_path(Path::new("/etc/bad\0path")));

    let report = run_seven_layer_health_audit_with_roots(
        Path::new("relative-niri"),
        Path::new("relative-xdg"),
        Path::new("relative-etc"),
    )
    .await;

    assert_eq!(report.items.len(), 7);
    assert_eq!(report.items[0].severity, AuditSeverity::Warn);
    assert!(report.items[0].detail_en.contains("not found"));
    assert!(report.items[5].detail_en.contains("pending .pacnew/.pacsave: 0"));
    assert!(report.items[6].detail_en.contains("Session env: not configured"));
    assert_eq!(
        report.ok_count + report.warn_count + report.error_count,
        report.items.len()
    );

    for item in &report.items {
        for en in [&item.layer_en, &item.title_en, &item.detail_en, &item.hint_en] {
            assert!(
                !en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "English audit text must contain 0 CJK chars: {en}"
            );
        }
        for field in [
            &item.layer_zh,
            &item.layer_en,
            &item.title_zh,
            &item.title_en,
            &item.detail_zh,
            &item.detail_en,
            &item.hint_zh,
            &item.hint_en,
        ] {
            assert!(!field.chars().any(|c| c.is_control() || c == '\u{202E}'));
        }
    }
}
