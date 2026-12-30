//! Private fixture coverage for anonymous output and the named fallback.
//! All conflicts are injected below our exclusively allocated runtime root.
use super::*;
use std::fs;
use std::os::unix::fs::{FileExt, PermissionsExt, symlink};

fn put(path: &Path, named: bool) -> PendingStream {
    let pending = PendingStream::prepare(path, None, named).unwrap();
    pending.file().write_all_at(b"video", 0).unwrap();
    pending
}

#[test]
fn no_public_file_until_commit_and_no_unused_staging_directories() {
    for named in [false, true] {
        let root = PrivateStage::in_runtime("stream").unwrap();
        let parent = root.path().join("folder/child");
        let path = parent.join("test & % '$ clip.mp4");
        let stream = put(&path, named);
        assert!(!path.exists());
        assert_eq!(stream.file().metadata().unwrap().mode() & 0o7777, 0o600);
        let published = stream.publish(5).unwrap();
        assert_eq!(published, StreamIdentity::inspect(&path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"video");
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        assert!(PendingStream::prepare(&path, None, named).is_err());
        fs::rename(&path, path.with_extension("previous")).unwrap();
        fs::write(&path, b"video").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_ne!(published, StreamIdentity::inspect(&path).unwrap());
    }
}

#[test]
fn abandoned_empty_or_wrong_size_output_is_never_published() {
    for named in [false, true] {
        let root = PrivateStage::in_runtime("stream").unwrap();
        let path = root.path().join("new.mp4");
        drop(put(&path, named));
        assert!(
            PendingStream::prepare(&path, None, named)
                .unwrap()
                .publish(0)
                .is_err()
        );
        assert!(put(&path, named).publish(6).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[test]
fn late_creator_and_symlink_destination_are_never_replaced() {
    for named in [false, true] {
        let root = PrivateStage::in_runtime("stream").unwrap();
        let path = root.path().join("saved.mp4");
        let stream = put(&path, named);
        fs::write(&path, b"keep").unwrap();
        assert!(stream.publish(5).is_err());
        let alias = root.path().join("alias.mp4");
        symlink(&path, &alias).unwrap();
        assert!(PendingStream::prepare(&alias, None, named).is_err());
        assert!(StreamIdentity::inspect(&alias).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }
}

#[test]
fn moving_the_output_parent_invalidates_publication() {
    for named in [false, true] {
        let root = PrivateStage::in_runtime("stream").unwrap();
        let parent = root.path().join("selected");
        let path = parent.join("output.mp4");
        let stream = put(&path, named);
        let moved = root.path().join("relocated");
        fs::rename(&parent, &moved).unwrap();
        symlink(&moved, &parent).unwrap();
        fs::write(&path, b"keep").unwrap();
        assert!(stream.publish(5).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        assert!(PendingStream::prepare(&parent.join("another.mp4"), None, named).is_err());
    }
}

#[test]
fn private_fallback_rejects_a_swapped_output_and_preserves_the_new_occupant() {
    let root = PrivateStage::in_runtime("stream").unwrap();
    let path = root.path().join("output.mp4");
    let stream = put(&path, true);
    let work = stream.fallback.as_ref().unwrap().path().join(DATA);
    fs::rename(&work, work.with_extension("saved")).unwrap();
    fs::write(&work, b"keep").unwrap();
    assert!(stream.publish(5).is_err());
    assert!(!path.exists());
    assert_eq!(fs::read(&work).unwrap(), b"keep");
    assert_eq!(fs::read(work.with_extension("saved")).unwrap(), b"video");
}

#[test]
fn reject_unsafe_parents_or_private_fallback_in_shared_directory() {
    let root = PrivateStage::in_runtime("stream").unwrap();
    let dir = root.path().join("public");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("video.mp4");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(PendingStream::prepare(&path, None, true).is_err());
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o755);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(PendingStream::create(&path).is_err());
    assert!(PendingStream::create(&dir.join("../bad.mp4")).is_err());
    assert!(PendingStream::create(Path::new("relative.mp4")).is_err());
}

#[test]
fn reviewed_output_does_not_recreate_a_missing_or_reassigned_directory() {
    let root = PrivateStage::in_runtime("stream").unwrap();
    let path = root.path().join("selected");
    let target = path.join("new.mp4");
    let pinned = Directory::output_parent(&path).unwrap();
    let id = pinned.identity().unwrap();
    fs::rename(&path, root.path().join("saved")).unwrap();
    assert!(PendingStream::create_reviewed(&target, id).is_err());
    assert!(!path.exists());
    fs::create_dir(&path).unwrap();
    assert!(PendingStream::create_reviewed(&target, id).is_err());
    assert_eq!(fs::read_dir(path).unwrap().count(), 0);
}
