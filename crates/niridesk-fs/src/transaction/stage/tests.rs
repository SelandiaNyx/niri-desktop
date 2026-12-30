//! Isolated rename, replacement, symlink and cleanup fixtures. The mount
//! test requires explicit disposable bind mounts inside a private namespace.
use super::*;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::PathBuf;

pub(super) struct Scratch(pub(super) PathBuf);
impl Scratch {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(scratch_name().unwrap());
        private(&path);
        Self(path)
    }

    pub(super) fn stage(&self) -> PrivateStage {
        open(&self.0).private_stage("test").unwrap()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // This fixture owns the enclosing tree, including test replacements.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn private(path: &Path) {
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
}

fn open(path: &Path) -> Directory {
    Directory::open(path, crate::effective_uid()).unwrap()
}

#[test]
fn runtime_label_never_adopts_an_existing_directory() {
    let first = PrivateStage::in_runtime("fixture").unwrap();
    let label = first.path().file_name().unwrap().to_str().unwrap();
    fs::write(first.path().join("keep"), b"other job").unwrap();
    let second = PrivateStage::in_runtime(label).unwrap();
    let child = second.path().to_owned();
    assert_ne!(child, first.path());
    assert_eq!(child.parent(), first.path().parent());
    assert_eq!(child.metadata().unwrap().mode() & 0o7777, 0o700);
    drop(second);
    assert!(!child.exists());
    assert_eq!(fs::read(first.path().join("keep")).unwrap(), b"other job");
    for invalid in ["", "..", "../escape", "x/y", "x\0y"] {
        assert!(PrivateStage::in_runtime(invalid).is_err());
    }
}

#[test]
fn unique_empty_and_nested_trees_disappear_without_opening_special_files() {
    let base = Scratch::new();
    let mut a = base.stage();
    let b = base.stage();
    assert_ne!(a.path(), b.path());
    assert_eq!(a.path().metadata().unwrap().mode() & 0o7777, 0o700);
    drop(b);
    let path = a.path().to_owned();
    a.create_input(Path::new("dir/inner/test.kdl"), b"data")
        .unwrap();
    a.create_input(Path::new("dir/other"), b"m").unwrap();
    a.begin_outputs().unwrap();
    fs::hard_link(path.join("dir/other"), path.join("sibling")).unwrap();
    fs::write(path.join(OsStr::from_bytes(b"leaf-\xff")), b"raw").unwrap();
    let keep = base.0.join("keep");
    fs::write(&keep, b"outside").unwrap();
    fs::hard_link(&keep, path.join("hard")).unwrap();
    symlink(&base.0, path.join("back")).unwrap();
    symlink("absent", path.join("broken")).unwrap();
    rustix::fs::mkfifoat(&a.directory.file, "pipe", Mode::from_raw_mode(0o600)).unwrap();
    drop(a);
    assert!(!path.exists());
    assert_eq!(fs::read(keep).unwrap(), b"outside");
    assert_eq!(fs::read_dir(&base.0).unwrap().count(), 1);
}

#[test]
fn first_input_never_adopts_an_existing_folder_or_symlink() {
    for link in [false, true] {
        let base = Scratch::new();
        let mut stage = base.stage();
        let dir = stage.path().join("back");
        if link {
            symlink(&base.0, &dir).unwrap();
        } else {
            private(&dir);
        }
        assert!(
            stage
                .create_input(Path::new("back/new"), b"refuse")
                .is_err()
        );
        assert!(stage.seal().is_err());
        drop(stage);
        assert!(dir.symlink_metadata().is_ok());
        assert!(!dir.join("new").exists());
    }
}

#[test]
fn nested_destination_replaced_between_input_writes_is_never_reused() {
    let base = Scratch::new();
    let mut stage = base.stage();
    stage.create_input(Path::new("sub/one"), b"old").unwrap();
    let dir = stage.path().join("sub");
    let moved = base.0.join("original");
    fs::rename(&dir, &moved).unwrap();
    private(&dir);
    fs::rename(moved.join("one"), dir.join("one")).unwrap();
    assert!(stage.create_input(Path::new("sub/two"), b"new").is_err());
    assert!(stage.seal().is_err());
    drop(stage);
    assert_eq!(fs::read(dir.join("one")).unwrap(), b"old");
    assert!(!dir.join("two").exists());
}

#[test]
fn creation_and_writes_refuse_escapes_shared_bases_and_overwrites() {
    let base = Scratch::new();
    for bad in ["", "../x", "x/z", "x\nz", "\0"] {
        assert!(open(&base.0).private_stage(bad).is_err());
    }
    let mut a = base.stage();
    for bad in ["", ".", "..", "../x", "/x", "a/../b"] {
        assert!(a.create_input(Path::new(bad), b"refuse").is_err());
    }
    a.create_input(Path::new("first"), b"ok").unwrap();
    assert!(a.create_input(Path::new("first"), b"wrong").is_err());
    drop(a);
    assert_eq!(fs::read_dir(&base.0).unwrap().count(), 0);
    fs::set_permissions(&base.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(open(&base.0).private_stage("shared").is_err());
}

#[test]
fn public_replacement_survives_even_after_a_successful_verification() {
    let base = Scratch::new();
    let stage = base.stage();
    let path = stage.path().to_owned();
    fs::write(path.join("original"), b"keep").unwrap();
    stage.verify().unwrap();
    fs::rename(&path, base.0.join("moved")).unwrap();
    private(&path);
    fs::write(path.join("new"), b"important").unwrap();
    assert!(stage.verify().is_err());
    drop(stage);
    assert_eq!(fs::read(path.join("new")).unwrap(), b"important");
    assert_eq!(fs::read(base.0.join("moved/original")).unwrap(), b"keep");
}

#[test]
fn replaced_parent_never_redirects_cleanup() {
    let base = Scratch::new();
    let parent = base.0.join("parent");
    let other = base.0.join("other");
    private(&parent);
    private(&other);
    let stage = open(&parent).private_stage("test").unwrap();
    let path = stage.path().to_owned();
    fs::rename(&parent, base.0.join("old")).unwrap();
    symlink(&other, &parent).unwrap();
    private(&path);
    fs::write(path.join("manual"), b"safe").unwrap();
    drop(stage);
    assert_eq!(fs::read(path.join("manual")).unwrap(), b"safe");
    assert!(base.0.join("old").join(path.file_name().unwrap()).exists());
}

#[test]
fn sealed_input_set_protects_late_additions_and_byte_identical_replacements() {
    for replace in [false, true] {
        let base = Scratch::new();
        let mut stage = base.stage();
        stage
            .create_input(Path::new("sub/entry"), b"reviewed")
            .unwrap();
        stage.seal().unwrap();
        stage.verify().unwrap();
        assert!(stage.create_input(Path::new("second"), b"no").is_err());
        let expected = stage
            .path()
            .join(if replace { "sub/entry" } else { "sub/late" });
        fs::write(base.0.join("new"), b"reviewed").unwrap();
        fs::rename(base.0.join("new"), &expected).unwrap();
        assert!(stage.verify().is_err());
        drop(stage);
        assert_eq!(fs::read(expected).unwrap(), b"reviewed");
    }
}

#[test]
fn unreviewed_files_before_sealing_are_not_adopted() {
    for name in ["extra", "conf/extra", "conf/known"] {
        let base = Scratch::new();
        let mut stage = base.stage();
        stage
            .create_input(Path::new("conf/known"), b"current")
            .unwrap();
        let surprise = stage.path().join(name);
        fs::write(&surprise, b"manual").unwrap();
        assert!(stage.seal().is_err());
        assert!(stage.begin_outputs().is_err());
        drop(stage);
        assert_eq!(fs::read(surprise).unwrap(), b"manual");
    }
}

#[test]
fn unchanged_sealed_tree_and_a_deep_tree_are_bounded() {
    let base = Scratch::new();
    let mut normal = base.stage();
    normal
        .create_input(Path::new("conf/leaf"), b"input")
        .unwrap();
    normal.seal().unwrap();
    drop(normal);
    assert_eq!(fs::read_dir(&base.0).unwrap().count(), 0);
    let deep = base.stage();
    let mut path = deep.path().to_owned();
    for _ in 0..66 {
        path.push("dir");
        fs::create_dir(&path).unwrap();
    }
    drop(deep);
    assert!(path.exists());
}

#[test]
#[ignore = "only with private disposable bind mounts under /run/k"]
fn refuse_child_mounts_including_same_device_bind_mounts() {
    assert_eq!(std::env::var("ND_STAGE_MOUNT_TEST").unwrap(), "1");
    let base = Path::new("/run/k/stage-mount");
    for case in ["same", "other", "regular"] {
        let parent = base.join(case);
        let path = parent.join("stage");
        let mut stage = PrivateStage {
            parent: open(&parent),
            directory: open(&path),
            sealed: None,
            authored: None,
        };
        let dir = path.join("mount");
        if case == "same" {
            assert_eq!(
                fs::metadata(&path).unwrap().dev(),
                fs::metadata(&dir).unwrap().dev()
            );
            assert!(
                stage
                    .create_input(Path::new("mount/escape"), b"no")
                    .is_err()
            );
            assert!(!dir.join("escape").exists());
        }
        assert_eq!(stage.seal().unwrap_err().raw_os_error(), Some(libc::EXDEV));
        drop(stage);
        assert!(path.join("owned").is_file());
        assert!(dir.exists());
    }
}
