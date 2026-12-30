//! Inject conflicts into the exact check/rename window in isolated directories.
//! No real settings, elevated privileges or special mount points are needed.

use super::*;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(publish::scratch_name().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
        Self(p)
    }

    fn open(&self) -> Directory {
        Directory::open(&self.0, crate::effective_uid()).unwrap()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create(dir: &Directory, name: &OsStr) -> Snapshot {
    dir.lock()
        .unwrap()
        .replace(name, 32, None, Some((b"old", 0o640)), |_| Ok(()))
        .unwrap()
        .unwrap()
}

#[test]
fn creation_update_undo_and_deletion_preserve_mode() {
    let root = Scratch::new();
    let dir = root.open();
    let name = OsStr::new("config");
    let image = create(&dir, name);
    assert_eq!(image.stamp.mode, 0o640);
    let lock = dir.lock().unwrap();
    assert!(root.open().lock().is_err());
    let next = lock
        .replace(
            name,
            32,
            Some(&image),
            Some((b"updated", 0o640)),
            |installed| {
                assert_eq!(installed.unwrap().data, b"updated");
                Ok(())
            },
        )
        .unwrap()
        .unwrap();
    assert!(next.stamp.ino != image.stamp.ino);
    assert!(
        lock.replace(name, 32, Some(&image), None, |_| Ok(()))
            .is_err()
    );
    assert!(
        lock.replace(name, 32, Some(&next), None, |value| {
            assert!(value.is_none());
            Ok(())
        })
        .unwrap()
        .is_none()
    );
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
}

#[test]
fn failure_to_commit_receipt_reverses_all_three_operations() {
    let root = Scratch::new();
    let dir = root.open();
    let name = OsStr::new("config");
    let failed = |_: Option<&Snapshot>| Err(io::Error::other("no space left"));
    assert!(
        dir.lock()
            .unwrap()
            .replace(name, 32, None, Some((b"one", 0o600)), failed)
            .is_err()
    );
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
    let original = create(&dir, name);
    for desired in [Some((b"new".as_slice(), 0o600)), None] {
        let before = dir.read(name, 32).unwrap().unwrap();
        assert!(
            dir.lock()
                .unwrap()
                .replace(name, 32, Some(&before), desired, failed)
                .is_err()
        );
        let after = dir.read(name, 32).unwrap().unwrap();
        assert!(after.same_after_move(&original));
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
    }
}

#[test]
fn a_late_writer_wins_creation_exchange_and_removal() {
    for before in [false, true] {
        for desired in [Some((b"new".as_slice(), 0o600)), None] {
            if !before && desired.is_none() {
                continue;
            }
            let root = Scratch::new();
            let dir = root.open();
            let name = OsStr::new("config");
            let old = before.then(|| create(&dir, name));
            let path = root.0.join(name);
            let err = dir.lock().unwrap().replace_checked(
                name,
                32,
                old.as_ref(),
                desired,
                || fs::write(&path, b"late").unwrap(),
                |_| panic!("must not record an unapplied edit"),
            );
            assert!(err.is_err());
            assert_eq!(fs::read(path).unwrap(), b"late");
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        }
    }
}

#[test]
fn a_late_symlink_or_changed_inode_is_preserved_without_following_it() {
    let root = Scratch::new();
    let dir = root.open();
    let name = OsStr::new("config");
    let path = root.0.join(name);
    let protected = root.0.join("private");
    fs::write(&protected, b"secret").unwrap();
    let old = create(&dir, name);
    let err = dir.lock().unwrap().replace_checked(
        name,
        32,
        Some(&old),
        Some((b"attack", 0o600)),
        || {
            fs::remove_file(&path).unwrap();
            symlink(&protected, &path).unwrap();
        },
        |_| panic!("must not commit"),
    );
    assert!(err.is_err() && path.is_symlink());
    assert_eq!(fs::read(&protected).unwrap(), b"secret");
    fs::remove_file(&path).unwrap();
    fs::write(&path, b"old").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(
        dir.lock()
            .unwrap()
            .replace(name, 32, Some(&old), None, |_| Ok(()))
            .is_err()
    );
    assert_eq!(fs::read(path).unwrap(), b"old");
}

#[test]
fn post_publish_foreign_change_survives_an_unavailable_receipt() {
    let root = Scratch::new();
    let dir = root.open();
    let name = OsStr::new("config");
    let old = create(&dir, name);
    let err = dir
        .lock()
        .unwrap()
        .replace(name, 32, Some(&old), Some((b"next", 0o600)), |_| {
            fs::write(root.0.join(name), b"foreign")?;
            Err(io::Error::other("no receipt"))
        });
    assert!(err.is_err());
    assert_eq!(fs::read(root.0.join(name)).unwrap(), b"foreign");
    let mut saved = fs::read_dir(&root.0)
        .unwrap()
        .flatten()
        .map(|f| fs::read(f.path()).unwrap())
        .collect::<Vec<_>>();
    saved.sort();
    assert_eq!(saved, [b"foreign".to_vec(), b"old".to_vec()]);
}

#[test]
fn reject_new_permissions_traversal_and_links() {
    let root = Scratch::new();
    let dir = root.open();
    let name = OsStr::new("edit");
    for n in ["", ".", "..", "a/b", "config/", "/etc"] {
        assert!(dir.read(OsStr::new(n), 32).is_err());
        assert!(dir.child(OsStr::new(n), true, false).is_err());
    }
    assert!(
        dir.lock()
            .unwrap()
            .replace(name, 1, None, Some((b"abc", 0o600)), |_| Ok(()))
            .is_err()
    );
    assert!(
        dir.lock()
            .unwrap()
            .replace(name, 32, None, Some((b"abc", 0o666)), |_| Ok(()))
            .is_err()
    );
    create(&dir, name);
    assert!(dir.read(name, 2).is_err());
    fs::hard_link(root.0.join(name), root.0.join("hard")).unwrap();
    assert!(dir.read(name, 32).is_err());
    assert!(dir.child(OsStr::new("history"), true, true).is_ok());
    symlink(root.0.join("history"), root.0.join("link")).unwrap();
    assert!(dir.child(OsStr::new("link"), false, true).is_err());
    fs::set_permissions(&root.0, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(dir.verify().is_err());
}

#[test]
fn directory_replacement_is_detected_before_publication() {
    let root = Scratch::new();
    let dir = root.open().child(OsStr::new("first"), true, true).unwrap();
    let name = OsStr::new("edit");
    let old = create(&dir, name);
    fs::rename(root.0.join("first"), root.0.join("moved")).unwrap();
    root.open().child(OsStr::new("first"), true, true).unwrap();
    assert!(
        dir.lock()
            .unwrap()
            .replace(name, 32, Some(&old), None, |_| Ok(()))
            .is_err()
    );
    assert_eq!(fs::read(root.0.join("moved/edit")).unwrap(), b"old");
    assert!(!root.0.join("first/edit").exists());
}

#[test]
fn private_creation_never_opens_or_overwrites_a_racing_destination() {
    let root = Scratch::new();
    let directory = root.open();
    let name = OsStr::new("state");
    let path = root.0.join(name);
    directory.create_private(name, b"first").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        directory
            .create_private(name, b"second")
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&path).unwrap(), b"first");
    symlink(&path, root.0.join("alias")).unwrap();
    assert!(
        directory
            .create_private(OsStr::new("alias"), b"third")
            .is_err()
    );
    assert!(
        directory
            .create_private(OsStr::new("../state"), b"fourth")
            .is_err()
    );
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 2);
    fs::set_permissions(&root.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(directory.create_private(OsStr::new("new"), b"").is_err());
}

#[test]
fn finished_sibling_is_published_only_once_with_its_recorded_identity() {
    let root = Scratch::new();
    let directory = root.open();
    let from = OsStr::new("stage");
    let to = OsStr::new("backup");
    directory.create_private(from, b"ok").unwrap();
    let stamp = directory.read(from, 2).unwrap().unwrap().stamp;
    let id = (stamp.dev, stamp.ino);
    assert!(directory.publish_private_sibling(from, to, (0, 0)).is_err());
    assert!(
        directory
            .publish_private_sibling(from, OsStr::new("../backup"), id)
            .is_err()
    );
    directory.publish_private_sibling(from, to, id).unwrap();
    directory.create_private(from, b"bad").unwrap();
    let second = directory.read(from, 3).unwrap().unwrap().stamp;
    assert!(
        directory
            .publish_private_sibling(from, to, (second.dev, second.ino))
            .is_err()
    );
    assert_eq!(fs::read(root.0.join(to)).unwrap(), b"ok");
    assert_eq!(fs::read(root.0.join(from)).unwrap(), b"bad");
}

#[test]
fn public_stamp_rejects_aliases_hidden_permissions_and_noncanonical_paths() {
    let root = Scratch::new();
    let dir = root.open();
    let file = root.0.join("nested/file");
    fs::create_dir(root.0.join("nested")).unwrap();
    fs::write(&file, "safe").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let gid = fs::metadata(&file).unwrap().gid();
    let check = |name: &str| dir.public_stamp(Path::new(name), gid, 4);
    let stamp = check("nested/file").unwrap();
    assert_eq!(stamp.ino, fs::metadata(&file).unwrap().ino());
    assert!(dir.public_stamp(Path::new("nested/file"), gid, 3).is_err());
    assert!(
        dir.public_stamp(Path::new("nested/file"), gid.wrapping_add(1), 4)
            .is_err()
    );
    symlink("nested", root.0.join("alias")).unwrap();
    symlink("file", root.0.join("nested/alias")).unwrap();
    for name in [
        "",
        ".",
        "./nested/file",
        "nested/file/",
        "nested//file",
        "nested/./file",
        "nested/../nested/file",
        "alias/file",
        "nested/alias",
    ] {
        assert!(check(name).is_err(), "{name}");
    }
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(check("nested/file").is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::hard_link(&file, root.0.join("copy")).unwrap();
    assert!(check("nested/file").is_err());
}

#[test]
fn create_conflict_never_opens_or_reads_an_unreviewed_file() {
    use rustix::fs::inotify;
    use std::mem::MaybeUninit;

    let root = Scratch::new();
    let directory = root.open();
    let file = OsStr::new("other");
    let path = root.0.join(file);
    directory.require_absent(file).unwrap();
    fs::write(&path, "private").unwrap();
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(
        &watch,
        &path,
        inotify::WatchFlags::OPEN | inotify::WatchFlags::ACCESS,
    )
    .unwrap();
    let mut buf = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buf);
    assert_eq!(
        directory.require_absent(file).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    let err = directory
        .lock()
        .unwrap()
        .replace(file, 1024, None, Some((b"mine", 0o600)), |_| Ok(()))
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::AlreadyExists);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    assert_eq!(fs::read(&path).unwrap(), b"private");
    assert!(events.next().is_ok());
    symlink("missing", root.0.join("link")).unwrap();
    for name in ["link", "../other", "dir/other", "."] {
        assert!(directory.require_absent(OsStr::new(name)).is_err());
    }
}

#[test]
fn child_directory_copy_is_private_cloexec_and_rejects_replacement() {
    use std::os::fd::AsRawFd;
    let root = Scratch::new();
    let path = root.0.join("stage");
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let dir = Directory::open(&path, crate::effective_uid()).unwrap();
    let child = dir.duplicate_private_for_child().unwrap();
    assert!(child.as_raw_fd() >= 10);
    assert!(
        rustix::io::fcntl_getfd(&child)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
    assert!(dir.duplicate_private_for_child().is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(&path, root.0.join("old")).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    assert!(dir.duplicate_private_for_child().is_err());
}
