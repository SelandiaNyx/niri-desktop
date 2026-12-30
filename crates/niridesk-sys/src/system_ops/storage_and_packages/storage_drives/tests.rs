//! Offline storage inventory fixtures. All mount tables, devices and IDs
//! are synthetic. These tests must never connect to UDisks or open a mount.

use super::removable::{media_path, selected};
use super::*;

const ROW: &str =
    "22 5 8:1 / /run/media/guest/Folder\\040One rw,nosuid shared:19 - ext4 /dev/sda1 rw,noexec\n";

#[test]
fn inventory_returns_no_private_fields_and_never_invents_capacity() {
    let raw = format!(
        "{ROW}33 5 0:35 / /mnt/shared rw - cifs //person:private@host/share rw,credentials=/private,username=secret\n"
    );
    let rows = mounts::parse(&raw).unwrap();
    let mut view = StorageOverview::default();
    mounts::populate(&rows, &mut view);
    assert!(view.mounts_available);
    assert_eq!(view.mounts.len(), 1);
    let row = &view.mounts[0];
    assert_eq!(row.mount_point, Path::new("/run/media/guest/Folder One"));
    assert_eq!(row.total_bytes, 0);
    assert!(view.capacity(row).is_some());
    let mut forged = row.clone();
    forged.device = "/dev/other".into();
    assert!(view.capacity(&forged).is_none());
    let json = serde_json::to_string(&view).unwrap();
    assert!(
        !json.contains("private") && !json.contains("secret") && !json.contains("measurements")
    );
    let copy: StorageOverview = serde_json::from_str(&json).unwrap();
    assert!(copy.capacity(row).is_none());
}

#[test]
fn hidden_duplicate_or_automount_paths_never_authorize_an_inspection() {
    let second = "33 5 0:35 / /run/media/guest/Folder\\040One rw - cifs //example/share rw\n";
    let duplicate = mounts::parse(&format!("{ROW}{second}")).unwrap();
    let mut view = StorageOverview::default();
    mounts::populate(&duplicate, &mut view);
    assert!(view.mounts.is_empty());
    let autofs = "34 5 0:58 / /run/media rw - autofs systemd-1 rw\n";
    let hidden = mounts::parse(&format!("{autofs}{ROW}")).unwrap();
    mounts::populate(&hidden, &mut view);
    assert!(view.capacity(&view.mounts[0]).is_none());
    for malformed in [
        "",
        "invalid",
        &format!("{ROW}{ROW}"),
        "2 1 0:1 / / rw - ext4",
    ] {
        assert!(mounts::parse(malformed).is_err());
    }
}

#[test]
fn unmount_is_limited_to_a_single_matching_partition_under_media() {
    let dev = libc::makedev(8, 1);
    let clean = mounts::parse(ROW).unwrap();
    assert!(selected(&clean, "sda1", dev).unwrap().is_some());
    assert!(selected(&clean, "sda1", libc::makedev(8, 2)).is_err());
    assert!(selected(&clean, "sdb1", dev).is_err());
    assert!(
        selected(&clean, "sdb1", libc::makedev(8, 2))
            .unwrap()
            .is_none()
    );
    for path in [
        "/",
        "/boot",
        "/boot/efi",
        "/efi",
        "/home",
        "/usr",
        "/var",
        "/.snapshots",
        "/run/media",
        "/media",
        "/var/lib",
        "/mnt",
        "/run/media/../boot",
    ] {
        assert!(!media_path(Path::new(path)));
        let mounted = mounts::parse(&ROW.replace("/run/media/guest/Folder\\040One", path)).unwrap();
        assert!(selected(&mounted, "sda1", dev).is_err());
    }
    for extra in [
        "33 5 8:1 / /home rw - ext4 /dev/sda1 rw\n",
        "33 5 8:2 / /run/media/guest/Folder\\040One rw - ext4 /dev/sda2 rw\n",
        "33 5 8:2 / /run/media/guest/Folder\\040One/child rw - ext4 /dev/sda2 rw\n",
    ] {
        let mounted = mounts::parse(&format!("{ROW}{extra}")).unwrap();
        assert!(selected(&mounted, "sda1", dev).is_err());
    }
}
