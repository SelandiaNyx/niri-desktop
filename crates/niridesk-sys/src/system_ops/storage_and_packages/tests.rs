//! Unit tests for `storage_and_packages` (pacman guardrails, cache cleaner, mounts, journald, UDisks2).
//!
//! - **What this file owns**: Verbatim unit tests migrated from the former `storage_and_packages.rs`.
//! - **Explicitly does NOT touch**: Pure logic & temporary directories only.

use std::collections::HashMap;
use std::env;
use std::fs;

use zbus::Variant;

use crate::system_ops::current_unix_ms;

use super::packages_and_virt::{
    build_terminal_install_command, build_terminal_uninstall_command, parse_pacman_desc_entry,
};
use super::storage_drives::{
    UdisksManagedObjects, collect_udisks2_removable, unescape_proc_mounts_field,
};
use super::systemd_journal::{parse_journalctl_json_lines, sanitize_journal_message};
use super::user_caches::clean_specific_cache_dir;

#[test]
fn terminal_pacman_cmd_desc_parser_and_safe_cache_cleaner_enforce_guards() {
    // Pacman terminal install/uninstall commands use `-S --needed` and `-Rn` (NEVER `-Sy` / `-Rns`)
    let cmd = build_terminal_install_command(&["yazi", "tesseract"], false).unwrap();
    assert!(cmd.contains(&"pacman".to_string()));
    assert!(cmd.contains(&"-S".to_string()));
    assert!(cmd.contains(&"--needed".to_string()));
    assert!(!cmd.iter().any(|a| a.contains("-Sy")));

    let rm_cmd = build_terminal_uninstall_command(&["yazi"]).unwrap();
    assert!(rm_cmd.contains(&"-Rn".to_string()));
    assert!(!rm_cmd.iter().any(|a| a.contains("-Rns")));
    assert!(build_terminal_uninstall_command(&["--noconfirm"]).is_err());

    // Pacman local desc parser
    let sample_desc = "%NAME%\nyazi\n\n%VERSION%\n26.9.1-2\n\n%DESC%\nBlazing fast terminal file manager\n\n%SIZE%\n35798210\n";
    let foreign = std::collections::HashSet::from(["google-chrome".to_string()]);
    let orphans = std::collections::HashSet::new();
    let parsed = parse_pacman_desc_entry(sample_desc, &foreign, &orphans).unwrap();
    assert_eq!(parsed.name, "yazi");
    assert_eq!(parsed.version, "26.9.1-2");
    assert!(parsed.explicit);
    assert!(!parsed.foreign);
    assert_eq!(parsed.installed_size_bytes, 35_798_210);

    // Flag injection rejected
    assert!(build_terminal_install_command(&["--noconfirm"], false).is_err());

    // Safe cache cleaner
    let tmp_cache = env::temp_dir().join(format!(
        "niridesk-cache-clean-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(tmp_cache.join("large")).unwrap();
    fs::write(tmp_cache.join("large/thumb1.png"), vec![0_u8; 2048]).unwrap();
    let freed = clean_specific_cache_dir(&tmp_cache).unwrap();
    assert_eq!(freed, 2048);
    assert!(tmp_cache.is_dir(), "root cache dir itself is preserved");
    assert_eq!(fs::read_dir(&tmp_cache).unwrap().count(), 0);
    let _ = fs::remove_dir_all(&tmp_cache);
}

#[test]
fn proc_mounts_octal_unescape_decodes_spaces_tabs_and_backslashes() {
    assert_eq!(
        unescape_proc_mounts_field("/run/media/niridesk/My\\040USB\\011Drive"),
        "/run/media/niridesk/My USB\tDrive"
    );
    assert_eq!(
        unescape_proc_mounts_field("/mnt/back\\134slash"),
        "/mnt/back\\slash"
    );
}

#[test]
fn journal_sanitizer_and_json_parser_strip_ansi_csi_osc_and_control_bytes() {
    // Real niri journald line emits ANSI dim + reset + yellow color escapes.
    let raw = "\x1b[2m2026-12-20T20:52:43.123Z\x1b[0m \x1b[33m WARN\x1b[0m \x1b[2mniri::backend\x1b[0m\x1b[2m:\x1b[0m 检测到\x1b]0;win\x07状态\x07正常\r\n";
    let clean = sanitize_journal_message(raw);
    assert_eq!(clean, "2026-12-20T20:52:43.123Z  WARN niri::backend: 检测到状态正常\n");
    assert!(!clean.contains('\x1b'));
    assert!(!clean.contains("[0m"));
    assert!(!clean.contains('\r'));
    assert!(!clean.contains('\x07'));

    // OSC ST-terminated hyperlink + 2-byte ESC + DEL stripped cleanly while keeping tabs.
    let osc_st = "\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x1b\\\t\x1b=ok\x7f";
    assert_eq!(sanitize_journal_message(osc_st), "link\tok");

    // Real `journalctl -o json` encodes messages containing ESC as JSON byte arrays.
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
fn collects_udisks2_removable_filesystems_and_skips_protected_root() {
    let mut objects: UdisksManagedObjects = HashMap::new();
    let drive_path =
        zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/drives/USB_TEST").unwrap();
    let mut drive_props = HashMap::new();
    drive_props.insert("Removable".to_string(), Variant::from(true).try_to_owned().unwrap());
    drive_props.insert("ConnectionBus".to_string(), Variant::from("usb").try_to_owned().unwrap());
    let mut drive_ifaces = HashMap::new();
    drive_ifaces.insert("org.freedesktop.UDisks2.Drive".to_string(), drive_props);
    objects.insert(drive_path.clone(), drive_ifaces);

    // Removable USB partition -> included
    let usb_path =
        zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/block_devices/sdb1").unwrap();
    let mut usb_block = HashMap::new();
    usb_block.insert("Device".to_string(), Variant::from(b"/dev/sdb1\0".to_vec()).try_to_owned().unwrap());
    usb_block.insert("IdType".to_string(), Variant::from("exfat").try_to_owned().unwrap());
    usb_block.insert("IdLabel".to_string(), Variant::from("USBKEY").try_to_owned().unwrap());
    usb_block.insert("Size".to_string(), Variant::from(64_000_u64).try_to_owned().unwrap());
    usb_block.insert("Drive".to_string(), Variant::from(drive_path.clone()).try_to_owned().unwrap());
    let mut usb_fs = HashMap::new();
    usb_fs.insert(
        "MountPoints".to_string(),
        Variant::from(vec![b"/run/media/test/USBKEY\0".to_vec()])
            .try_to_owned()
            .unwrap(),
    );
    let mut usb_ifaces = HashMap::new();
    usb_ifaces.insert("org.freedesktop.UDisks2.Block".to_string(), usb_block);
    usb_ifaces.insert("org.freedesktop.UDisks2.Filesystem".to_string(), usb_fs);
    objects.insert(usb_path, usb_ifaces);

    // Protected `/` root partition -> excluded even if marked removable
    let root_path =
        zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/block_devices/sda1").unwrap();
    let mut root_block = HashMap::new();
    root_block.insert("Device".to_string(), Variant::from(b"/dev/sda1\0".to_vec()).try_to_owned().unwrap());
    root_block.insert("IdType".to_string(), Variant::from("btrfs").try_to_owned().unwrap());
    root_block.insert("Drive".to_string(), Variant::from(drive_path).try_to_owned().unwrap());
    let mut root_fs = HashMap::new();
    root_fs.insert(
        "MountPoints".to_string(),
        Variant::from(vec![b"/\0".to_vec()]).try_to_owned().unwrap(),
    );
    let mut root_ifaces = HashMap::new();
    root_ifaces.insert("org.freedesktop.UDisks2.Block".to_string(), root_block);
    root_ifaces.insert("org.freedesktop.UDisks2.Filesystem".to_string(), root_fs);
    objects.insert(root_path, root_ifaces);

    let drives = collect_udisks2_removable(&objects);
    assert_eq!(drives.len(), 1);
    assert_eq!(drives[0].block_device, "/dev/sdb1");
    assert_eq!(drives[0].label, "USBKEY");
    assert_eq!(drives[0].fstype, "exfat");
    assert_eq!(drives[0].mountpoint.as_deref(), Some("/run/media/test/USBKEY"));
    assert!(drives[0].removable);
}

#[test]
fn journal_and_udisks2_strip_canonical_17_bidi_and_bound_array_integers() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let cleaned = sanitize_journal_message(&format!("ok{bidi_all}\u{0085}\u{009B}!"));
    assert_eq!(cleaned, "ok!");

    let json_line = serde_json::json!({
        "__REALTIME_TIMESTAMP": "1",
        "PRIORITY": 99,
        "_SYSTEMD_USER_UNIT": format!("app{bidi_all}.service"),
        "MESSAGE": [b'h', 999, b'i'],
    })
    .to_string();
    let entries = parse_journalctl_json_lines(&json_line, "");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].priority, 7);
    assert_eq!(entries[0].unit, "app.service");
    assert_eq!(entries[0].message, "hi");

    let mut objects: UdisksManagedObjects = HashMap::new();
    let drive_path =
        zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/drives/USB_BIDI").unwrap();
    let mut drive_props = HashMap::new();
    drive_props.insert("Removable".to_string(), Variant::from(true).try_to_owned().unwrap());
    let mut drive_ifaces = HashMap::new();
    drive_ifaces.insert("org.freedesktop.UDisks2.Drive".to_string(), drive_props);
    objects.insert(drive_path.clone(), drive_ifaces);

    let part_path =
        zbus::OwnedObjectPath::try_from("/org/freedesktop/UDisks2/block_devices/sdc1").unwrap();
    let mut block = HashMap::new();
    block.insert("Device".to_string(), Variant::from(b"/dev/sdc1\0".to_vec()).try_to_owned().unwrap());
    block.insert("IdType".to_string(), Variant::from(format!("ext4{bidi_all}")).try_to_owned().unwrap());
    block.insert("IdLabel".to_string(), Variant::from(format!("USB{bidi_all}\x07")).try_to_owned().unwrap());
    block.insert("Drive".to_string(), Variant::from(drive_path).try_to_owned().unwrap());
    let mut ifaces = HashMap::new();
    ifaces.insert("org.freedesktop.UDisks2.Block".to_string(), block);
    ifaces.insert("org.freedesktop.UDisks2.Filesystem".to_string(), HashMap::new());
    objects.insert(part_path, ifaces);

    let drives = collect_udisks2_removable(&objects);
    assert_eq!(drives.len(), 1);
    assert_eq!(drives[0].label, "USB");
    assert_eq!(drives[0].fstype, "ext4");
}
