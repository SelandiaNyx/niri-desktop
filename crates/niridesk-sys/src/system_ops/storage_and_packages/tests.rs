//! Unit tests for `storage_and_packages` (pacman guardrails, cache cleaner, mounts, journald, UDisks2).
//!
//! - **What this file owns**: Pure-logic and RAII temp-directory unit tests covering pacman argv
//!   guards, desc parsing, symlink/depth-safe cache cleanup, `/proc/mounts` unescaping, journald
//!   ANSI/Bidi/control/JSON sanitization, systemd unit enums, and UDisks2 filtering/validation.
//! - **Explicitly does NOT touch**: Never calls `env::set_var`, never spawns privileged commands,
//!   never hits D-Bus, and never hardcodes host paths.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zbus::Variant;

use super::packages_and_virt::parse_pacman_desc_entry;
use crate::aur_onboarding::build_aur_package_command;
use crate::app_store_and_netsec::{build_polkit_install_packages_args,build_polkit_uninstall_packages_args};
use super::storage_drives::{
    UdisksManagedObjects, collect_udisks2_removable, udisks2_mount_removable,
    udisks2_unmount_removable, unescape_proc_mounts_field,
};
use super::systemd_journal::{
    JournalLogFilter, SystemdUnitAction, parse_journalctl_json_lines, sanitize_journal_message,
    sanitize_single_line_text,
};
use super::user_caches::clean_specific_cache_dir;
use crate::system_ops::SystemOpsError;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalar values (`Zs`/`Zl`/`Zp`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-sp-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create RAII temp dir");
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

fn owned_path(s: &str) -> zbus::OwnedObjectPath {
    zbus::OwnedObjectPath::try_from(s).expect("valid object path")
}

fn insert_drive(
    objects: &mut UdisksManagedObjects,
    path: &str,
    removable: bool,
    media_removable: bool,
    bus: Option<&str>,
) -> zbus::OwnedObjectPath {
    let p = owned_path(path);
    let mut props = HashMap::new();
    props.insert("Removable".into(), Variant::from(removable).try_to_owned().expect("bool"));
    props.insert("MediaRemovable".into(), Variant::from(media_removable).try_to_owned().expect("bool"));
    if let Some(b) = bus {
        props.insert("ConnectionBus".into(), Variant::from(b).try_to_owned().expect("str"));
    }
    objects.insert(p.clone(), HashMap::from([("org.freedesktop.UDisks2.Drive".into(), props)]));
    p
}

#[allow(clippy::too_many_arguments)]
fn insert_fs_block(
    objects: &mut UdisksManagedObjects,
    path: &str,
    device: &[u8],
    fstype: &str,
    label: Option<&str>,
    size_bytes: Option<u64>,
    drive: Option<zbus::OwnedObjectPath>,
    mountpoints: Vec<Vec<u8>>,
) {
    let mut block = HashMap::new();
    block.insert("Device".into(), Variant::from(device.to_vec()).try_to_owned().expect("bytes"));
    block.insert("IdType".into(), Variant::from(fstype).try_to_owned().expect("str"));
    if let Some(lbl) = label {
        block.insert("IdLabel".into(), Variant::from(lbl).try_to_owned().expect("str"));
    }
    if let Some(sz) = size_bytes {
        block.insert("Size".into(), Variant::from(sz).try_to_owned().expect("u64"));
    }
    if let Some(drv) = drive {
        block.insert("Drive".into(), Variant::from(drv).try_to_owned().expect("path"));
    }
    let mut fs_props = HashMap::new();
    if !mountpoints.is_empty() {
        fs_props.insert("MountPoints".into(), Variant::from(mountpoints).try_to_owned().expect("mps"));
    }
    objects.insert(
        owned_path(path),
        HashMap::from([
            ("org.freedesktop.UDisks2.Block".into(), block),
            ("org.freedesktop.UDisks2.Filesystem".into(), fs_props),
        ]),
    );
}

#[test]
fn terminal_pacman_cmd_desc_parser_and_safe_cache_cleaner_enforce_guards() {
    // Native package changes always include an explicit end-of-options boundary.
    let cmd = build_polkit_install_packages_args(&["yazi".into(), "tesseract".into(), "yazi".into()]).unwrap();
    let sep = cmd.iter().position(|a| a == "--").unwrap();
    assert!(cmd[..sep].contains(&"pacman".to_string()));
    assert!(cmd[..sep].contains(&"-S".to_string()));
    assert!(cmd[..sep].contains(&"--needed".to_string()));
    assert!(!cmd.iter().any(|a| a.contains("-Sy")));
    assert_eq!(&cmd[sep + 1..], &["yazi".to_string(), "tesseract".to_string()]);

    let rm_cmd = build_polkit_uninstall_packages_args(&["yazi".into(), "yazi".into()]).unwrap();
    let rm_sep = rm_cmd.iter().position(|a| a == "--").unwrap();
    assert!(rm_cmd[..rm_sep].contains(&"-R".to_string()));
    assert!(!rm_cmd.iter().any(|a| a.contains("-Rns")));
    assert_eq!(&rm_cmd[rm_sep + 1..], &["yazi".to_string()]);

    // AUR mode either selects paru/yay with `-S --needed --` or fails cleanly when absent.
    match build_aur_package_command(&["yazi"]) {
        Ok(aur_cmd) => {
            assert!(aur_cmd.iter().any(|a| a == "paru" || a == "yay"));
            assert!(aur_cmd.ends_with(&["--aur","--needed","--","yazi"].map(String::from)));
            assert!(!aur_cmd.iter().any(|a| a.contains("-Sy")));
        }
        Err(SystemOpsError::CommandFailed(_)) => {}
        Err(other) => panic!("unexpected AUR error: {other:?}"),
    }

    let tmp_cache = TempDir::new("cache-clean");
    fs::create_dir_all(tmp_cache.path().join("large")).unwrap();
    fs::write(tmp_cache.path().join("large/thumb1.png"), vec![0_u8; 2048]).unwrap();
    let freed = clean_specific_cache_dir(tmp_cache.path()).unwrap();
    assert_eq!(freed, 2048);
    assert!(tmp_cache.path().is_dir(), "root cache dir itself is preserved");
    assert_eq!(fs::read_dir(tmp_cache.path()).unwrap().count(), 0);
}

#[test]
fn terminal_pacman_commands_reject_injection_bidi_controls_unicode_ws_and_bounds() {
    let overlong = "a".repeat(129);
    for bad in [
        &[][..],
        &[""],
        &["   "],
        &["-Sy"],
        &["--noconfirm"],
        &["yazi\u{202E}"],
        &["yazi\x07"],
        &["yazi\u{00A0}foo"],
        &["yazi\nfoo"],
        &[overlong.as_str()],
    ] {
        assert!(
            matches!(
                build_aur_package_command(bad),
                Err(SystemOpsError::Validation(_))
            ),
            "install must reject {bad:?}"
        );
        assert!(
            matches!(
                build_polkit_uninstall_packages_args(&bad.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
                Err(SystemOpsError::Validation(_))
            ),
            "uninstall must reject {bad:?}"
        );
    }
    let too_many: Vec<&str> = vec!["yazi"; 257];
    assert!(matches!(
        build_aur_package_command(&too_many),
        Err(SystemOpsError::Validation(_))
    ));
}

#[test]
fn pacman_desc_parser_handles_bounds_overflow_bidi_controls_and_unicode_ws() {
    let bidi_all: String = ALL_17_BIDI.iter().collect();
    let ws_all: String = UNICODE_WS_18.iter().collect();
    let foreign = HashSet::from(["google-chrome".to_string()]);
    let orphans = HashSet::new();

    // Valid desc with Bidi + controls + Unicode whitespace + max u64 size.
    let sample_desc = format!(
        "%NAME%\nyazi{bidi_all}\x07\n\n%VERSION%\n26.9.1-2{bidi_all}\n\n\
         %DESC%\nfast{ws_all}tool\x1b\n\n%SIZE%\n{}\n\n%REASON%\n0\n",
        u64::MAX
    );
    let parsed = parse_pacman_desc_entry(&sample_desc, &foreign, &orphans).unwrap();
    assert_eq!(parsed.name, "yazi");
    assert_eq!(parsed.version, "26.9.1-2");
    assert_eq!(parsed.description, format!("fast{ws_all}tool"));
    assert_eq!(parsed.installed_size_bytes, u64::MAX);
    assert!(parsed.explicit);
    assert!(!parsed.foreign);

    // Overflowing/negative `%SIZE%` ignored; `%REASON%` != "1" stays explicit.
    let overflow_desc =
        "%NAME%\npkg\n\n%SIZE%\n18446744073709551616\n-10\n\n%REASON%\n2\n\n%NAME%\nother\n";
    let p2 = parse_pacman_desc_entry(overflow_desc, &foreign, &orphans).unwrap();
    assert_eq!(p2.name, "pkg");
    assert_eq!(p2.installed_size_bytes, 0);
    assert!(p2.explicit);

    // `%REASON%` = 1 marks dependency (non-explicit); Bidi-only `%NAME%` returns None.
    let dep_desc = "%NAME%\nlibfoo\n\n%REASON%\n1\n";
    assert!(!parse_pacman_desc_entry(dep_desc, &foreign, &orphans).unwrap().explicit);
    let bidi_name = format!("%NAME%\n{bidi_all}\x00\n\n%VERSION%\n1.0\n");
    assert!(parse_pacman_desc_entry(&bidi_name, &foreign, &orphans).is_none());
}

#[test]
fn safe_cache_cleaner_enforces_symlink_file_missing_and_depth_guards() {
    let base = TempDir::new("cache-guards");

    // Missing directory is a no-op returning 0.
    assert_eq!(clean_specific_cache_dir(&base.path().join("missing")).unwrap(), 0);

    // Regular file as root is rejected with Validation.
    let regular_file = base.path().join("not-a-dir");
    fs::write(&regular_file, b"abc").unwrap();
    assert!(matches!(
        clean_specific_cache_dir(&regular_file),
        Err(SystemOpsError::Validation(_))
    ));

    // Symlinked cache root is rejected with PermissionDenied and target stays intact.
    let outside = base.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let sentinel = outside.join("keep.txt");
    fs::write(&sentinel, b"do-not-delete").unwrap();
    let root_link = base.path().join("root-link");
    symlink(&outside, &root_link).unwrap();
    assert!(matches!(
        clean_specific_cache_dir(&root_link),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(sentinel.is_file());

    // Symlinked child file and child dir inside a real cache root are unlinked without
    // deleting or counting external targets.
    let cache_root = base.path().join("cache");
    fs::create_dir_all(&cache_root).unwrap();
    fs::write(cache_root.join("real.bin"), vec![1_u8; 100]).unwrap();
    symlink(&sentinel, cache_root.join("file-link")).unwrap();
    symlink(&outside, cache_root.join("dir-link")).unwrap();
    let freed = clean_specific_cache_dir(&cache_root).unwrap();
    assert_eq!(freed, 100);
    assert!(sentinel.is_file(), "external target file must survive");
    assert_eq!(fs::read_dir(&cache_root).unwrap().count(), 0);

    // NOTE: In `user_caches.rs`, `measure_dir_non_symlink_inner` silently returns `(0, 0)` past
    // `MAX_CACHE_DEPTH` (32), while `clear_children_preserve_root` returns `Err(InvalidData)` after
    // walking into depth 33 (so sibling files earlier in iteration may already be removed).
    let mut deep = base.path().join("deep");
    for i in 0..34 {
        deep = deep.join(format!("d{i}"));
    }
    fs::create_dir_all(&deep).unwrap();
    assert!(matches!(
        clean_specific_cache_dir(&base.path().join("deep")),
        Err(SystemOpsError::Io(e)) if e.kind() == std::io::ErrorKind::InvalidData
    ));
}

#[test]
fn proc_mounts_octal_unescape_decodes_valid_incomplete_utf8_and_overflow_octals() {
    assert_eq!(
        unescape_proc_mounts_field("/run/media/niridesk/My\\040USB\\011Drive\\012Line"),
        "/run/media/niridesk/My USB\tDrive\nLine"
    );
    assert_eq!(
        unescape_proc_mounts_field("/mnt/back\\134slash"),
        "/mnt/back\\slash"
    );
    assert_eq!(unescape_proc_mounts_field("\\\\040"), "\\ ");
    assert_eq!(unescape_proc_mounts_field("end\\"), "end\\");
    assert_eq!(unescape_proc_mounts_field("\\0"), "\\0");
    assert_eq!(unescape_proc_mounts_field("\\04"), "\\04");
    assert_eq!(unescape_proc_mounts_field("\\048"), "\\048");
    assert_eq!(unescape_proc_mounts_field("\\abc"), "\\abc");
    assert_eq!(unescape_proc_mounts_field("/mnt/测试\\040U盘"), "/mnt/测试 U盘");
    assert_eq!(unescape_proc_mounts_field("\\377"), "\u{FFFD}");
    assert_eq!(unescape_proc_mounts_field("\\000"), "\0");
    // Octal escapes above 0o377 must remain literal rather than wrapping mod 256.
    assert_eq!(unescape_proc_mounts_field("\\400"), "\\400");
    assert_eq!(unescape_proc_mounts_field("\\777"), "\\777");
    assert_eq!(unescape_proc_mounts_field("\\\\400"), "\\\\400");
}

#[test]
fn sanitize_single_line_text_strips_bidi_17_controls_65_keeps_ws_18_and_truncates_utf8() {
    assert_eq!(sanitize_single_line_text("abc", 0), "");
    assert_eq!(sanitize_single_line_text("", 16), "");

    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_single_line_text(&format!("a{ch}b"), 16), "ab", "bidi {ch:?}");
    }
    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        // Whitespace control chars (`\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`) map to `' '`.
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(sanitize_single_line_text(&format!("a{ch}b"), 16), expected, "ctrl {ch:?}");
    }
    let ws_all: String = UNICODE_WS_18.iter().collect();
    assert_eq!(sanitize_single_line_text(&format!("a{ws_all}b"), 128), format!("a{ws_all}b"));

    // Multi-byte UTF-8 byte-boundary truncation never splits a scalar.
    assert_eq!(sanitize_single_line_text("你好世界", 5), "你");
    assert_eq!(sanitize_single_line_text("你好世界", 6), "你好");
    assert_eq!(sanitize_single_line_text("🦀ok", 3), "");
    assert_eq!(sanitize_single_line_text("🦀ok", 4), "🦀");
}

#[test]
fn journal_sanitizer_and_json_parser_strip_ansi_csi_osc_and_control_bytes() {
    let raw = "\x1b[2m2026-12-20T20:52:43.123Z\x1b[0m \x1b[33m WARN\x1b[0m \x1b[2mniri::backend\x1b[0m\x1b[2m:\x1b[0m 检测到\x1b]0;win\x07状态\x07正常\r\n";
    let clean = sanitize_journal_message(raw);
    assert_eq!(clean, "2026-12-20T20:52:43.123Z  WARN niri::backend: 检测到状态正常\n");
    assert!(!clean.contains('\x1b') && !clean.contains("[0m") && !clean.contains('\r'));

    // OSC ST-terminated hyperlink + 2-byte ESC + DEL stripped while preserving tabs/Unicode ws.
    let osc_st = "\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x1b\\\t\x1b=ok\x7f";
    assert_eq!(sanitize_journal_message(osc_st), "link\tok");
    // Unterminated CSI/OSC and trailing lone ESC consume safely without panicking.
    assert_eq!(sanitize_journal_message("a\x1b[31"), "a");
    assert_eq!(sanitize_journal_message("b\x1b]0;title"), "b");
    assert_eq!(sanitize_journal_message("c\x1b"), "c");
    assert_eq!(sanitize_journal_message("\x1b]0;x\x1by\x07z"), "z");
    // Bare CR is dropped rather than normalized to LF.
    assert_eq!(sanitize_journal_message("foo\rbar"), "foobar");
    // 8-bit C1 CSI (`U+009B`) strips parameters/intermediate/final bytes without eating UTF-8.
    assert_eq!(sanitize_journal_message("ok\u{009B}31m!"), "ok!");
    assert_eq!(sanitize_journal_message("ok\u{009B}31;1m!"), "ok!");
    assert_eq!(sanitize_journal_message("ok\u{009B}!p!"), "ok!");
    assert_eq!(sanitize_journal_message("ok\u{009B}31\nline2"), "ok\nline2");
    assert_eq!(sanitize_journal_message("ok\u{009B}日志"), "ok日志");

    for ch in all_65_controls() {
        let out = sanitize_journal_message(&format!("x{ch}y"));
        let expected = match ch {
            '\t' | '\n' => format!("x{ch}y"),
            // `\x1b` consumes a 2-byte ESC sequence; `\u{009B}` consumes `y` as CSI final byte.
            '\x1b' | '\u{009B}' => "x".to_string(),
            _ => "xy".to_string(),
        };
        assert_eq!(out, expected, "journal ctrl {ch:?}");
    }
    let ws_all: String = UNICODE_WS_18.iter().collect();
    assert_eq!(sanitize_journal_message(&format!("x{ws_all}y")), format!("x{ws_all}y"));

    let msg_bytes: Vec<u8> = b"\x1b[2m20:52:43\x1b[0m \x1b[33mWARN\x1b[0m niri: pageflip".to_vec();
    let json_line = serde_json::json!({
        "__REALTIME_TIMESTAMP": "1797799963000000",
        "PRIORITY": "4",
        "_SYSTEMD_USER_UNIT": "niri.service",
        "_PID": "4242",
        "MESSAGE": msg_bytes,
    })
    .to_string();
    let entries = parse_journalctl_json_lines(&json_line, "warn niri");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].unit, "niri.service");
    assert_eq!(entries[0].priority, 4);
    assert_eq!(entries[0].pid, Some(4242));
    assert_eq!(entries[0].message, "20:52:43 WARN niri: pageflip");
}

#[test]
fn journal_parser_handles_unit_fallbacks_priority_pid_timestamp_and_caps() {
    let ndjson = [
        "",
        "-- Reboot --",
        "{not json}",
        r#"{"MESSAGE": null}"#,
        r#"{"_SYSTEMD_UNIT": "sshd.service", "MESSAGE": "ok", "__REALTIME_TIMESTAMP": "18446744073709551615", "_PID": "4294967295", "PRIORITY": 2}"#,
        r#"{"SYSLOG_IDENTIFIER": "kernel", "MESSAGE": "hi", "__REALTIME_TIMESTAMP": "99999999999999999999999", "_PID": "4294967296", "PRIORITY": 256}"#,
        // Blank/Bidi-only `_SYSTEMD_USER_UNIT` falls through to `_SYSTEMD_UNIT` / `SYSLOG_IDENTIFIER`.
        r#"{"_SYSTEMD_USER_UNIT": "\u202e", "_SYSTEMD_UNIT": "fallback.service", "MESSAGE": "m", "PRIORITY": "0"}"#,
        r#"{"_SYSTEMD_USER_UNIT": "   \t", "_SYSTEMD_UNIT": "\u200b", "SYSLOG_IDENTIFIER": "id1", "MESSAGE": "m2", "PRIORITY": "8"}"#,
    ]
    .join("\n");
    let entries = parse_journalctl_json_lines(&ndjson, "");
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].unit, "sshd.service");
    assert_eq!(entries[0].timestamp_usec, u64::MAX);
    assert_eq!(entries[0].pid, Some(u32::MAX));
    assert_eq!(entries[0].priority, 2);

    assert_eq!(entries[1].unit, "kernel");
    assert_eq!(entries[1].timestamp_usec, 0);
    assert_eq!(entries[1].pid, None);
    // `PRIORITY >= 8` (including 256) clamps to debug priority `7`.
    assert_eq!(entries[1].priority, 7);

    assert_eq!(entries[2].unit, "fallback.service");
    assert_eq!(entries[2].priority, 0);

    assert_eq!(entries[3].unit, "id1");
    assert_eq!(entries[3].priority, 7);

    // Keyword filter matches sanitized unit case-insensitively.
    assert_eq!(parse_journalctl_json_lines(&ndjson, "  SSHD ").len(), 1);

    // Byte-array message is capped at 65536 bytes.
    let big_arr: Vec<u8> = vec![b'a'; 70_000];
    let big_line = serde_json::json!({ "MESSAGE": big_arr }).to_string();
    assert_eq!(parse_journalctl_json_lines(&big_line, "")[0].message.len(), 65_536);

    // Entry count is capped at MAX_JOURNAL_ENTRIES (2000).
    let many = std::iter::repeat_n(r#"{"MESSAGE":"x"}"#, 2050)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(parse_journalctl_json_lines(&many, "").len(), 2000);
}

#[test]
fn systemd_unit_action_verbs_and_journal_filter_defaults() {
    assert_eq!(SystemdUnitAction::Start.as_cli_verb(), "start");
    assert_eq!(SystemdUnitAction::Stop.as_cli_verb(), "stop");
    assert_eq!(SystemdUnitAction::Restart.as_cli_verb(), "restart");
    assert_eq!(SystemdUnitAction::Enable.as_cli_verb(), "enable");
    assert_eq!(SystemdUnitAction::Disable.as_cli_verb(), "disable");
    let def = JournalLogFilter::default();
    assert!(def.user_scope);
    assert!(def.unit.is_none());
    assert!(def.max_priority.is_none());
    assert!(def.keyword.is_empty());
    assert_eq!(def.limit, 200);
}

#[test]
fn collects_udisks2_removable_filesystems_and_skips_protected_root() {
    let mut objects: UdisksManagedObjects = HashMap::new();
    let rm_drive = insert_drive(&mut objects, "/org/freedesktop/UDisks2/drives/USB_TEST", true, false, Some("usb"));
    let media_drive = insert_drive(&mut objects, "/org/freedesktop/UDisks2/drives/SD_TEST", false, true, None);
    let bus_drive = insert_drive(&mut objects, "/org/freedesktop/UDisks2/drives/USB_BUS", false, false, Some("USB"));
    let fixed_drive = insert_drive(&mut objects, "/org/freedesktop/UDisks2/drives/NVME_FIX", false, false, Some("pcie"));

    for (path, dev, ft, lbl, sz, drv, mps) in [
        ("/org/freedesktop/UDisks2/block_devices/sdb1", &b"/dev/sdb1\0"[..], "exfat", Some("USBKEY"), Some(64_000), Some(rm_drive.clone()), vec![b"/run/media/test/USBKEY\0".to_vec()]),
        // Unmounted MediaRemovable card with empty label -> falls back to dev_path, max size preserved.
        ("/org/freedesktop/UDisks2/block_devices/mmcblk0p1", &b"/dev/mmcblk0p1\0"[..], "vfat", Some(""), Some(u64::MAX), Some(media_drive), vec![]),
        // Case-insensitive ConnectionBus="USB" included even if Removable/MediaRemovable are false.
        ("/org/freedesktop/UDisks2/block_devices/sdd1", &b"/dev/sdd1\0"[..], "ext4", None, None, Some(bus_drive), vec![]),
        // Non-removable mounted under `/run/media/` included with removable=false.
        ("/org/freedesktop/UDisks2/block_devices/sde1", &b"/dev/sde1\0"[..], "ext4", Some("EXT"), None, Some(fixed_drive.clone()), vec![b"/run/media/test/EXT\0".to_vec()]),
        // Non-removable mounted outside `/run/media/` excluded.
        ("/org/freedesktop/UDisks2/block_devices/sdf1", &b"/dev/sdf1\0"[..], "ext4", None, None, Some(fixed_drive), vec![b"/mnt/data\0".to_vec()]),
        // Swap (even with Bidi char) excluded.
        ("/org/freedesktop/UDisks2/block_devices/swap0", &b"/dev/swap0\0"[..], "swap\u{200B}", None, None, Some(rm_drive.clone()), vec![]),
    ] {
        insert_fs_block(&mut objects, path, dev, ft, lbl, sz, drv, mps);
    }
    for (idx, mp) in ["/", "/boot", "/boot/efi", "/efi", "/home", "/usr", "/var", "/.snapshots"].iter().enumerate() {
        let mut mp_bytes = mp.as_bytes().to_vec();
        mp_bytes.push(0);
        insert_fs_block(&mut objects, &format!("/org/freedesktop/UDisks2/block_devices/prot{idx}"), format!("/dev/prot{idx}\0").as_bytes(), "btrfs", None, None, Some(rm_drive.clone()), vec![mp_bytes]);
    }
    // Every entry in `MountPoints` is checked so a secondary protected path (e.g. `/home`) or
    // one preceded by an empty string still excludes the block device.
    insert_fs_block(&mut objects, "/org/freedesktop/UDisks2/block_devices/sdg1", b"/dev/sdg1\0", "ext4", Some("DUAL"), None, Some(rm_drive.clone()), vec![b"/run/media/test/DUAL\0".to_vec(), b"/home\0".to_vec()]);
    insert_fs_block(&mut objects, "/org/freedesktop/UDisks2/block_devices/sdh1", b"/dev/sdh1\0", "ext4", Some("EMPTY_FIRST"), None, Some(rm_drive), vec![b"\0".to_vec(), b"/boot\0".to_vec()]);

    let drives = collect_udisks2_removable(&objects);
    let devs: Vec<&str> = drives.iter().map(|d| d.block_device.as_str()).collect();
    assert_eq!(devs, vec!["/dev/mmcblk0p1", "/dev/sdb1", "/dev/sdd1", "/dev/sde1"]);
    assert_eq!(drives[0].label, "/dev/mmcblk0p1");
    assert_eq!(drives[0].size_bytes, u64::MAX);
    assert!(drives[0].mountpoint.is_none());
    assert_eq!(drives[1].label, "USBKEY");
    assert!(drives[1].removable);
    assert!(drives[2].removable);
    assert!(!drives[3].removable);
}

#[test]
fn journal_and_udisks2_strip_canonical_17_bidi_and_bound_array_integers() {
    let bidi_all: String = ALL_17_BIDI.iter().collect();
    assert_eq!(sanitize_journal_message(&format!("ok{bidi_all}\u{0085}\u{009B}31m!")), "ok!");
    assert_eq!(sanitize_journal_message(&format!("ok{bidi_all}\u{0085}\u{009B}!")), "ok");

    let json_line = serde_json::json!({
        "__REALTIME_TIMESTAMP": "1",
        "PRIORITY": 99,
        "_SYSTEMD_USER_UNIT": format!("app{bidi_all}.service"),
        "MESSAGE": [b'h', 999, -1, b'i'],
    })
    .to_string();
    let entries = parse_journalctl_json_lines(&json_line, "");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].priority, 7);
    assert_eq!(entries[0].unit, "app.service");
    assert_eq!(entries[0].message, "hi");

    let mut objects: UdisksManagedObjects = HashMap::new();
    let drive_path = insert_drive(&mut objects, "/org/freedesktop/UDisks2/drives/USB_BIDI", true, false, None);
    let long_label = format!("L{bidi_all}\x07{}", "x".repeat(300));
    insert_fs_block(&mut objects, "/org/freedesktop/UDisks2/block_devices/sdc1", b"/dev/sdc1\0", &format!("ext4{bidi_all}\x1b"), Some(&long_label), None, Some(drive_path.clone()), vec![]);
    let drives = collect_udisks2_removable(&objects);
    assert_eq!(drives.len(), 1);
    assert_eq!(drives[0].fstype, "ext4");
    assert_eq!(drives[0].label.len(), 256);
    assert!(!drives[0].label.contains('\u{202E}') && !drives[0].label.contains('\x07'));

    // `MAX_REMOVABLE_DRIVES` caps output at 128 entries.
    for i in 0..140 {
        insert_fs_block(&mut objects, &format!("/org/freedesktop/UDisks2/block_devices/cap{i}"), format!("/dev/cap{i}\0").as_bytes(), "ext4", None, None, Some(drive_path.clone()), vec![]);
    }
    assert_eq!(collect_udisks2_removable(&objects).len(), 128);
}

#[test]
fn udisks2_mount_and_unmount_reject_invalid_block_device_names() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("build current_thread runtime");
    let overlong = format!("/dev/{}", "a".repeat(129));
    for bad in [
        "",
        "sdb1",
        "/dev/",
        "/dev/../sda",
        "/dev/a/b",
        "/dev/sd-1",
        "/dev/sd\x071",
        "/dev/sd\u{202E}1",
        overlong.as_str(),
    ] {
        let mount_res = rt.block_on(udisks2_mount_removable(bad));
        assert!(
            matches!(mount_res, Err(SystemOpsError::Validation(_))),
            "mount must reject {bad:?}"
        );
        let unmount_res = rt.block_on(udisks2_unmount_removable(bad));
        assert!(
            matches!(unmount_res, Err(SystemOpsError::Validation(_))),
            "unmount must reject {bad:?}"
        );
    }
}
