//! Temporary vendor installations only. None of these tests queries systemd,
//! D-Bus, the host's /proc or the Bluetooth daemon.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

const BLUEZ: &str = "[Unit]\nDescription=Bluetooth service\n[Service]\nType=dbus\nBusName=org.bluez\nExecStart=/usr/lib/bluetooth/bluetoothd\nConfigurationDirectory=bluetooth\nProtectSystem=strict\n[Install]\nAlias=dbus-org.bluez.service\n";

#[test]
fn default_config_only() {
    assert_eq!(command(BLUEZ), Some(COMMANDS[0]));
    for line in [
        "ExecStart=/usr/lib/bluetooth/bluetoothd -f /other",
        "ExecStart=/usr/lib/bluetooth/bluetoothd -E",
        "ExecStart=/usr/lib/bluetooth/bluetoothd --experimental",
        "ExecStart=/usr/lib/bluetooth/bluetoothd\\\n --flag",
        "ExecStart=/usr/bin/env bluetoothd",
        "ExecStart=/usr/bin/other",
        "ExecStart=",
        "ExecStart=/usr/lib/bluetooth/bluetoothd\nEnvironment=LD_PRELOAD=/other",
        "ExecStart=/usr/lib/bluetooth/bluetoothd\nRootDirectory=/other",
        "ExecStart=/usr/lib/bluetooth/bluetoothd\nBindReadOnlyPaths=/other:/etc/bluetooth",
        "ExecStart=/usr/lib/bluetooth/bluetoothd\nExecStart=/usr/lib/bluetooth/bluetoothd",
        "ExecStart=/usr/lib/bluetooth/bluetoothd\n[Service]",
    ] {
        assert!(command(&BLUEZ.replace("ExecStart=/usr/lib/bluetooth/bluetoothd", line)).is_none());
    }
    assert!(command(&BLUEZ.replace("org.bluez", "org.other")).is_none());
}

#[test]
fn local_overrides_masks_aliases_or_replaced_executable_invalidate_vendor() {
    let top = std::env::temp_dir().join(proof::new_nonce().unwrap());
    fs::create_dir(&top).unwrap();
    let uid = niridesk_fs::effective_uid();
    let gid = rustix::process::getegid().as_raw();
    let read = || vendor(&top, uid, gid);
    let write = |p: &Path, text: &[u8], mode| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    };
    assert!(read().is_err());
    let unit = top.join(VENDOR_DIR).join(UNIT);
    let exe = top.join(&COMMANDS[0][1..]);
    write(&unit, BLUEZ.as_bytes(), 0o644);
    assert!(read().is_err());
    write(&exe, b"#!/bin/sh\n", 0o755);
    assert!(read().is_err());
    let mut header = [0; 20];
    header[..7].copy_from_slice(b"\x7FELF\x02\x01\x01");
    header[16..20].copy_from_slice(&[3, 0, 62, 0]);
    write(&exe, &header, 0o755);
    let before = read().unwrap();
    assert_eq!(before.command, COMMANDS[0]);
    let system = top.join("etc/systemd/system");
    fs::create_dir_all(&system).unwrap();
    let alias = system.join("dbus-org.bluez.service");
    symlink(VENDOR, &alias).unwrap();
    assert_eq!(read().unwrap().installation, before.installation);
    fs::remove_file(&alias).unwrap();
    symlink("/dev/null", &alias).unwrap();
    assert!(read().is_err());
    fs::remove_file(alias).unwrap();
    for shadow in [
        "etc/systemd/system/bluetooth.service",
        "usr/local/lib/systemd/system/bluetooth.service",
        "run/systemd/transient/bluetooth.service",
        "run/systemd/generator.early/bluetooth.service",
        "etc/systemd/system/dbus-org.bluez.service.d/a.conf",
        "usr/lib/systemd/system/service.d/override.conf",
        "run/systemd/system/bluetooth.service.d/b.conf",
    ] {
        let path = top.join(shadow);
        write(&path, b"[Service]\nExecStart=/other\n", 0o644);
        assert!(read().is_err(), "{shadow}");
        fs::remove_file(path).unwrap();
        assert!(read().is_ok());
    }
    let old = exe.with_extension("old");
    fs::rename(&exe, &old).unwrap();
    symlink(&old, &exe).unwrap();
    assert!(read().is_err());
    fs::remove_file(&exe).unwrap();
    write(&exe, &header, 0o755);
    assert_ne!(read().unwrap().installation, before.installation);
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(read().is_err());
    fs::remove_dir_all(top).unwrap();
}
