//! Synthetic metadata only. All test roots and attributes are created
//! privately. No live collector, actual memory images or authority required.

use super::*;
use rustix::fs::{XattrFlags, setxattr};
use std::cell::Cell;
use std::fs as stdfs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

const ACTOR: u32 = 31498;
const BOOT: &str = "d051a9286f85432a9a0eaf55f348f77d";
fn name() -> String {
    format!("core.demo\\x2eapp.{ACTOR}.{BOOT}.501.1797768944000000.zst")
}
fn attr(path: &Path, key: &str, value: &str) {
    setxattr(
        path,
        format!("user.coredump.{key}"),
        value.as_bytes(),
        XattrFlags::empty(),
    )
    .unwrap();
}

struct Tree(PathBuf);
impl Drop for Tree {
    fn drop(&mut self) {
        stdfs::remove_dir_all(&self.0).unwrap();
    }
}
impl Tree {
    fn file(&self, n: &str) -> PathBuf {
        let path = self.0.join(n);
        stdfs::write(&path, "fixture").unwrap();
        stdfs::set_permissions(&path, stdfs::Permissions::from_mode(0o640)).unwrap();
        for (k, v) in [
            ("uid", "31498"),
            ("pid", "501"),
            ("timestamp", "1797768944000000"),
            ("comm", "demo.app"),
            ("signal", "11"),
        ] {
            attr(&path, k, v);
        }
        path
    }
    fn setup() -> (Self, Store, PathBuf) {
        let dir = Self(
            niridesk_fs::private_runtime_or_temp_dir(&format!(
                "dump-test-{}",
                proof::new_nonce().unwrap()
            ))
            .unwrap(),
        );
        let store = Store {
            dir: File::open(&dir.0).unwrap(),
            actor: ACTOR,
            owner: dir.0.metadata().unwrap().uid(),
        };
        let file = dir.file(&name());
        (dir, store, file)
    }
}

#[test]
fn supports_only_canonical_identifiers_and_known_storage_formats() {
    let n = name();
    for suffix in ["", ".xz", ".lz4", ".zst"] {
        let full = n.replace(".zst", suffix);
        let parsed = parse(&full).unwrap();
        assert_eq!((parsed.pid, parsed.uid, parsed.boot), (501, ACTOR, BOOT));
    }
    for (a, b) in [
        (".zst", ".tmp"),
        (BOOT, "boot"),
        (BOOT, "00000000000000000000000000000000"),
        ("501", "0501"),
        ("501", "+1"),
        ("501", "0"),
        ("demo", "a/b"),
        ("demo", "\n"),
        ("31498", "4294967295"),
    ] {
        assert!(parse(&n.replace(a, b)).is_none());
    }
}

#[test]
fn list_and_release_only_the_exact_reviewed_user_record() {
    let (dir, store, path) = Tree::setup();
    let other = dir.file(&name().replace("31498", "31499"));
    attr(&other, "uid", "31499");
    let unrelated = dir.file("core.keep.forever");
    let second = dir.file(&name().replace(BOOT, "11111111111111111111111111111111"));
    let inv = store.list().unwrap();
    assert_eq!(
        (inv.total_bytes, inv.total_count, inv.limited),
        (14, 2, false)
    );
    let selected = inv.entries.iter().find(|e| e.boot() == BOOT).unwrap();
    assert_eq!(selected.comm(), "demo.app");
    assert!(store.locate("not-a-token").is_err());
    let opened = store.locate(selected.version()).unwrap();
    store.remove(opened, || Ok(())).unwrap();
    assert!(!path.exists());
    assert!(store.locate(selected.version()).is_err());
    assert!(other.is_file() && unrelated.is_file() && second.is_file());
    assert_eq!(store.list().unwrap().total_count, 1);
}

#[test]
fn rejects_links_writable_parent_unknown_xattrs_and_actor_mismatches() {
    let (dir, mut store, path) = Tree::setup();
    let version = store.inspect(&name()).unwrap().entry.version;
    attr(&path, "uid", "0");
    assert!(store.locate(&version).is_err());
    assert!(store.list().unwrap().limited);
    attr(&path, "uid", "31498");
    attr(&path, "comm", "different");
    assert!(store.inspect(&name()).is_err());
    attr(&path, "comm", "demo.app");
    attr(&path, "timestamp", "1");
    assert!(store.inspect(&name()).is_err());
    attr(&path, "timestamp", "1797768944000000");
    store.actor = 0;
    assert!(store.inspect(&name()).is_err());
    store.actor = ACTOR + 1;
    assert_eq!(store.list().unwrap().total_count, 0);
    store.actor = ACTOR;
    assert!(store.inspect(&name()).is_ok());
    stdfs::set_permissions(&path, stdfs::Permissions::from_mode(0o644)).unwrap();
    assert!(store.inspect(&name()).is_err());
    stdfs::set_permissions(&path, stdfs::Permissions::from_mode(0o600)).unwrap();
    let linked = dir.0.join("linked");
    stdfs::hard_link(&path, &linked).unwrap();
    assert!(store.inspect(&name()).is_err());
    stdfs::remove_file(&path).unwrap();
    symlink(&linked, &path).unwrap();
    assert!(store.inspect(&name()).is_err());
    stdfs::set_permissions(&dir.0, stdfs::Permissions::from_mode(0o770)).unwrap();
    assert!(store.list().is_err());
}

#[test]
fn rejection_before_confirmation_and_same_name_replacement_at_commit() {
    let (dir, store, path) = Tree::setup();
    let earlier = store.inspect(&name()).unwrap();
    stdfs::rename(&path, dir.0.join("first")).unwrap();
    dir.file(&name());
    assert!(store.remove(earlier, || Ok(())).is_err());
    let reviewed = store.inspect(&name()).unwrap();
    let called = Cell::new(false);
    let retired = dir.0.join("second");
    assert!(
        store
            .remove(reviewed, || {
                if !called.replace(true) {
                    stdfs::rename(&path, &retired).unwrap();
                    dir.file(&name());
                    // Fill the vacancy with another valid-looking file.
                    stdfs::write(&path, "replacement").unwrap();
                }
                Ok(())
            })
            .is_err()
    );
    assert_eq!(stdfs::read_to_string(&path).unwrap(), "replacement");
    assert_eq!(stdfs::read_to_string(&retired).unwrap(), "fixture");
    assert_eq!(stdfs::read_dir(&dir.0).unwrap().count(), 3);
}

#[test]
fn late_replacement_is_never_removed_or_overwritten_on_rollback() {
    let (dir, store, path) = Tree::setup();
    let candidate = store.inspect(&name()).unwrap();
    let calls = Cell::new(0usize);
    let result = store.remove(candidate, || {
        calls.set(calls.get() + 1);
        if calls.get() == 2 {
            dir.file(&name());
            stdfs::write(&path, "unreviewed").unwrap();
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Other);
    assert_eq!(stdfs::read_to_string(&path).unwrap(), "unreviewed");
    let retained = stdfs::read_dir(&dir.0)
        .unwrap()
        .filter_map(|e| {
            let e = e.unwrap();
            e.file_name()
                .to_str()?
                .starts_with(".niridesk-crash-")
                .then(|| e.path())
        })
        .collect::<Vec<_>>();
    assert_eq!(retained.len(), 1);
    assert_eq!(stdfs::read_to_string(&retained[0]).unwrap(), "fixture");
}

#[test]
fn missing_evidence_or_more_than_one_link_is_not_a_repairable_mismatch() {
    let (dir, store, path) = Tree::setup();
    let old = store.inspect(&name()).unwrap();
    stdfs::hard_link(&path, dir.0.join("shared")).unwrap();
    assert!(store.remove(old, || Ok(())).is_err());
    assert!(path.is_file());
    stdfs::remove_file(&path).unwrap();
    stdfs::write(&path, b"without attributes").unwrap();
    stdfs::set_permissions(&path, stdfs::Permissions::from_mode(0o600)).unwrap();
    let report = store.list().unwrap();
    assert!(report.limited && report.entries.is_empty());
}
