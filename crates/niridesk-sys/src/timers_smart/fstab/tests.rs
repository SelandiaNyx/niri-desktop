//! Private, synthetic tables and alias trees. No real devices, mountpoints,
//! credentials or system configuration are consulted by these tests.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use FstabDifference as Diff;
use FstabStatus::*;
use std::{fs, os::unix::fs::symlink};

#[test]
fn only_the_configured_source_and_subvolume_belong_to_a_row() {
    let raw = concat!(
        "/dev/diskA /srv ext4 defaults\n",
        "/dev/diskB /docs btrfs subvol=@docs\n",
        "/dev/diskC /work/ btrfs subvol=/@work,subvolid=2\n",
        "/dev/diskD /host auto defaults\n",
        "/dev/diskE /data ext4 defaults\n",
        "/dev/diskF /other ext4 nofail\n",
        "/dev/diskG /mnt ext4 defaults\n",
        "/dev/diskH /scratch ext4 defaults\n",
    );
    let live = concat!(
        "/dev/diskB /srv ext4 rw\n",
        "/dev/diskB /docs btrfs rw,subvol=/@other\n",
        "/dev/diskC /work btrfs rw,subvolid=2,subvol=/@work\n",
        "/dev/diskD /host xfs rw\n",
        "/dev/diskE /data vfat rw\n",
        "systemd-1 /scratch autofs rw\n",
    );
    let rows = parse_fstab_with_live_mounts(raw, live, None);
    assert_eq!(rows[0].differences, [Diff::Source]);
    assert_eq!(rows[1].differences, [Diff::Subvolume]);
    assert_eq!(rows[4].differences, [Diff::FileSystem]);
    assert_eq!(
        rows.iter().map(|r| r.status).collect::<Vec<_>>(),
        [
            Different, Different, Matched, Matched, Different, Optional, Inactive, Unverified
        ]
    );
    assert_eq!(rows.iter().filter(|r| r.live_mounted).count(), 2);
}

#[test]
fn explicit_flags_are_checked_without_requiring_boot_instructions_at_runtime() {
    let raw = concat!(
        "/dev/a /data ext4 noauto,nofail,nodev,nosuid,noexec,ro 0 0\n",
        "/dev/b /docs btrfs defaults,ro,rw,dev,suid,exec,compress=zstd,x-systemd.automount\n",
        "/dev/c /boot vfat fmask=0077,dmask=0022,uid=500\n",
        "/dev/d /home ext4 defaults,noexec,exec,noatime\n",
    );
    let live = concat!(
        "/dev/a /data ext4 rw,nodev\n",
        "/dev/b /docs btrfs rw,relatime,compress=zstd:3\n",
        "/dev/c /boot vfat rw,fmask=77,dmask=022,uid=502\n",
        "/dev/d /home ext4 rw,noatime\n",
    );
    let rows = parse_fstab_with_live_mounts(raw, live, None);
    for key in ["ro", "nosuid", "noexec"] {
        assert!(rows[0].differences.contains(&Diff::Option(key.into())));
    }
    assert!(rows[0].live_mounted);
    assert_eq!(rows[0].status, Different);
    assert_eq!(rows[1].status, Matched);
    assert_eq!(rows[2].differences, [Diff::Option("uid".into())]);
    assert_eq!(rows[3].status, Matched);
}

#[test]
fn credentials_and_unknown_values_never_enter_display_debug_or_serialization() {
    let raw = concat!(
        "//user:secret@host/share /data cifs username=secret,password=secret,credentials=/private/secret,foo=secret,rw,nosuid\n",
        "sshfs#secret@server:/secret /docs fuse.sshfs identityfile=secret,_netdev,secret\n",
        "/dev/a /home btrfs subvol=/secret,compress=secret\n",
        "/dev/b /boot ext4 ro,secret,token=secret,noexec\n",
    );
    let live = concat!(
        "//user:secret@host/share /data cifs rw,nosuid,username=secret\n",
        "sshfs#secret@server:/secret /docs fuse.sshfs rw\n",
        "/dev/a /home btrfs rw,subvol=/active\n",
        "/dev/b /boot ext4 rw\n",
    );
    let rows = parse_fstab_with_live_mounts(raw, live, None);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].source, "…");
    assert_eq!(rows[0].live_source.as_deref(), Some("…"));
    assert_eq!(rows[0].options, "rw,nosuid");
    assert!(rows.iter().all(|r| r.options_hidden));
    for text in [serde_json::to_string(&rows).unwrap(), format!("{rows:?}")] {
        for value in [
            "secret",
            "user:",
            "/private",
            "password",
            "identityfile",
            "username",
            "credentials",
        ] {
            assert!(!text.contains(value));
        }
    }
}

#[test]
fn escaped_identifiers_and_overmounts_never_collapse_onto_visible_names() {
    let raw = concat!(
        "/dev/a /work\\040 ext4 defaults\n",
        "/dev/b /home ext4 defaults\n",
        "/dev/c /stack ext4 defaults\n",
        "/dev/d /dup ext4 defaults\n",
        "/dev/e /dup/ ext4 defaults\n",
        "/dev/f /t\\011b ext4 defaults\n",
    );
    let live = concat!(
        "/dev/a /work ext4 rw\n",
        "/dev/b /ho\u{202e}me ext4 rw\n",
        "/dev/c /stack ext4 rw\n",
        "/dev/x /stack ext4 rw\n",
        "/dev/d /dup ext4 rw\n",
        "/dev/f /tb ext4 rw\n",
    );
    let rows = parse_fstab_with_live_mounts(raw, live, None);
    assert_eq!(
        rows.iter().map(|r| r.status).collect::<Vec<_>>(),
        [
            Inactive, Inactive, Ambiguous, Ambiguous, Ambiguous, Inactive
        ]
    );
    assert!(rows.iter().all(|row| !row.live_mounted));
}

#[test]
fn device_aliases_use_local_link_text_only_without_opening_the_device() {
    let stage = create_unique_stage_dir("fstab-alias").unwrap();
    let disk = stage.0.join("disk");
    fs::create_dir_all(disk.join("by-partlabel")).unwrap();
    symlink("../../fixture", disk.join("by-partlabel/A\\x20B")).unwrap();
    symlink("../../../outside", disk.join("by-partlabel/elsewhere")).unwrap();
    // There is no "fixture" file. Its symlink target text suffices, even
    // if the device itself would block forever or wake from standby.
    let raw = "PARTLABEL=A\\040B /data ext4 defaults\nPARTLABEL=elsewhere /app ext4 defaults\n";
    let live = format!(
        "{} /data ext4 rw\n/outside /app ext4 rw\n",
        stage.0.join("fixture").display()
    );
    let rows = parse_fstab_with_live_mounts_and_disk_dir(raw, &live, None, Some(&disk));
    assert_eq!(rows[0].status, Matched);
    assert_eq!(rows[1].status, Unverified);
    assert_eq!(
        parse_fstab_with_live_mounts(raw, &live, None)[0].status,
        Unverified
    );
}

#[test]
fn swap_priority_and_table_failures_are_distinct_from_an_inactive_swap() {
    let raw = "/swap\\040file none swap pri=10\n/dev/a none swap defaults\n";
    let swaps = concat!(
        "Filename Type Size Used Priority\n",
        "/swap\\040file file 128 0 -2\n",
        "/dev/a partition 200 15 3\n",
    );
    let rows = parse_fstab_with_live_mounts(raw, "", Some(swaps));
    assert_eq!(rows[0].differences, [Diff::Priority]);
    assert!(rows[0].live_mounted);
    assert_eq!(rows[1].status, Matched);
    assert_eq!(
        parse_fstab_with_live_mounts(raw, "", None)[0].status,
        Unavailable
    );
    assert_eq!(
        parse_fstab_with_live_mounts(raw, "", Some("Filename Type Size Used Priority"))[0].status,
        Inactive
    );
}

#[test]
fn partial_and_unavailable_tables_are_reported_without_accessing_mount_targets() {
    assert_eq!(
        parse_fstab_with_live_mounts("/dev/a /data ext4 rw", "malformed", None)[0].status,
        Unavailable
    );
    let stage = create_unique_stage_dir("fstab-availability").unwrap();
    let path = stage.0.join("table");
    let live = stage.0.join("live");
    assert!(!read(&path, &live, None, None).available);
    fs::write(&path, "").unwrap();
    assert!(read(&path, &live, None, None).available);
    let mut raw = String::from("broken line\n");
    for i in 0..=MAX_ENTRIES {
        raw.push_str(&format!("/dev/fixture /home/{i} ext4 rw\n"));
    }
    fs::write(&path, &raw).unwrap();
    let report = read(&path, &live, None, None);
    assert!(report.truncated && report.available);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.entries.len(), MAX_ENTRIES);
    assert!(report.entries.iter().all(|r| r.status == Unavailable));
    symlink(&path, &live).unwrap();
    assert!(!read(&live, &path, None, None).available);
}
