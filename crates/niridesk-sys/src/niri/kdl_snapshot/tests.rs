//! Synthetic KDL trees and private archives only. No compositor, session
//! service, private user profile or shell script is executed.

use super::{manager::*, restore};
use crate::{fs_safe::sockets::SocketWorkspace, niri::includes::Tree};
use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

mod anchors;
mod policy;
mod recovery;
mod schedule;

struct Fixture {
    root: SocketWorkspace,
    dir: PathBuf,
    mgr: NiriSnapshotManager,
}

impl Fixture {
    fn new(config: &str) -> Self {
        let root = SocketWorkspace::new().unwrap();
        let dir = root.join("Niri profile $ & % ' 女");
        fs::create_dir_all(dir.join("conf")).unwrap();
        fs::write(dir.join("config.kdl"), config).unwrap();
        let mgr = NiriSnapshotManager::new(&dir, root.join("state/recovery-snapshots"));
        Self { root, dir, mgr }
    }

    fn write(&self, rel: &str, source: &str) {
        fs::write(self.dir.join(rel), source).unwrap();
    }
    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.dir.join(rel)).unwrap()
    }
    fn backup(&self) -> KdlBackup {
        self.mgr.prepare_backup().unwrap().save("test").unwrap()
    }
    fn archive(&self, row: &KdlBackup) -> PathBuf {
        self.mgr
            .snapshots_root
            .join("private-v2")
            .join(format!("{}.json", row.meta().id))
    }
}

#[test]
fn no_side_effects_on_read_and_no_partial_snapshots() {
    let f = Fixture::new("layout { gaps 8; }\n");
    assert!(f.mgr.backups().unwrap().entries.is_empty());
    let draft = f.mgr.prepare_backup().unwrap();
    assert!(!f.mgr.snapshots_root.exists());
    assert_eq!(draft.paths().collect::<Vec<_>>(), ["config.kdl"]);
    assert_eq!(draft.bytes(), f.read("config.kdl").len());
    f.write("conf/new.kdl", "// changed\n");
    assert_eq!(
        draft.save("old").err().unwrap().kind(),
        ErrorKind::AlreadyExists
    );
    assert!(!f.mgr.snapshots_root.exists());
    let row = f
        .mgr
        .prepare_backup()
        .unwrap()
        .save(" My\n backup\u{2060} ")
        .unwrap();
    assert_eq!(row.meta().label, "My backup");
    assert_eq!(row.meta().file_count, 2);
    let archive = f.archive(&row);
    assert_eq!(
        archive.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        archive
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let list = f.mgr.backups().unwrap();
    assert_eq!(list.entries.len(), 1);
    assert_eq!(list.unreadable, 0);
    assert!(!list.limited);
}

#[test]
fn removal_is_reversible_and_each_step_requires_the_actual_version() {
    let f = Fixture::new("layout { gaps 8; }\n");
    let row = f.backup();
    assert!(row.erase_deleted().is_err());
    row.toggle_deleted().unwrap();
    assert!(row.toggle_deleted().is_err());
    let deleted = f.mgr.backups().unwrap().entries.remove(0);
    assert!(deleted.removed());
    assert!(deleted.review().is_err());
    deleted.toggle_deleted().unwrap();
    assert!(deleted.erase_deleted().is_err());
    let active = f.mgr.backups().unwrap().entries.remove(0);
    assert!(!active.removed());
    active.toggle_deleted().unwrap();
    f.mgr
        .backups()
        .unwrap()
        .entries
        .remove(0)
        .erase_deleted()
        .unwrap();
    assert!(f.mgr.backups().unwrap().entries.is_empty());
    assert_eq!(f.read("config.kdl"), "layout { gaps 8; }\n");
}

#[test]
fn archived_inodes_private_modes_and_link_targets_are_checked_at_action_time() {
    let f = Fixture::new("layout {}\n");
    let row = f.backup();
    let path = f.archive(&row);
    let outside = f.root.join("outside");
    fs::rename(&path, &outside).unwrap();
    fs::copy(&outside, &path).unwrap();
    assert!(row.review().is_err());
    assert!(row.toggle_deleted().is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(f.mgr.backups().unwrap().unreadable, 1);
    fs::remove_file(&path).unwrap();
    symlink(&outside, &path).unwrap();
    let index = f.mgr.backups().unwrap();
    assert!(index.entries.is_empty());
    assert_eq!(index.unreadable, 1);
    assert!(row.toggle_deleted().is_err());
    assert!(outside.exists());
}

#[test]
fn legacy_path_is_ignored_and_cannot_authorize_deletion_or_restore() {
    let f = Fixture::new("layout {}\n");
    let root = f.mgr.snapshots_root.join("snap-123");
    fs::create_dir_all(root.join("files")).unwrap();
    fs::write(root.join("files/config.kdl"), "layout { gaps 7; }\n").unwrap();
    fs::write(root.join("metadata.json"),r#"{"id":"snap-123","created_at_ms":123,"label":"local","file_count":1,"snapshot_dir":"../../elsewhere"}"#).unwrap();
    let row = f.mgr.backups().unwrap().entries.remove(0);
    assert_eq!(row.meta().snapshot_dir, root);
    assert!(row.is_legacy());
    assert!(row.toggle_deleted().is_err());
    let review = row.review().unwrap();
    assert_eq!(review.files()[0].status(), KdlFileStatus::Legacy);
    assert!(review.apply(&[0]).is_err());
    assert_eq!(f.read("config.kdl"), "layout {}\n");
    fs::write(root.join("metadata.json"),r#"{"id":"snap-123","created_at_ms":123,"label":"changed","file_count":1,"snapshot_dir":"x"}"#).unwrap();
    assert!(row.review().is_err());
}

#[test]
fn malformed_duplicate_or_oversize_input_and_untrusted_roots_never_publish() {
    let f = Fixture::new("layout {}\n");
    let row = f.backup();
    let path = f.archive(&row);
    let bytes = fs::read_to_string(&path).unwrap();
    fs::write(&path, bytes.replacen('{', r#"{"label":"duplicate","#, 1)).unwrap();
    assert_eq!(f.mgr.backups().unwrap().unreadable, 1);
    f.write("conf/huge.kdl", &"X".repeat(LIMIT + 1));
    assert!(f.mgr.prepare_backup().is_err());
    fs::remove_file(f.dir.join("config.kdl")).unwrap();
    fs::remove_file(f.dir.join("conf/huge.kdl")).unwrap();
    assert!(f.mgr.prepare_backup().is_err());
    f.write("config.kdl", "layout {}\n");
    let overlap = NiriSnapshotManager::new(&f.dir, f.dir.join("backup"));
    assert!(overlap.prepare_backup().is_err());
    let alias = f.root.join("fake-state");
    symlink(&f.mgr.snapshots_root, &alias).unwrap();
    let unsafe_store = NiriSnapshotManager::new(&f.dir, alias);
    assert!(unsafe_store.prepare_backup().is_err());
    for id in [
        "",
        ".",
        "..",
        "snap-1/x",
        "snap-1\\x",
        "snap-1\u{2060}",
        "snap-1-",
        "x",
    ] {
        assert!(f.mgr.inspect_snapshot(id).is_err());
    }
}
