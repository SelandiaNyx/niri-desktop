//! Directory and file identity checks for the display transaction.
//! Only the user's niri directory may be a dotfile-manager symlink.
use super::{fixture::config, *};
use crate::niri::display::files::Store;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, symlink};

#[test]
fn allow_root_link_but_stop_on_retarget_or_subdirectory_replacement() {
    let (dir, mut paths) = config();
    let link = dir.join("stow");
    symlink(&paths.niri, &link).unwrap();
    paths.niri = link.clone();
    let store = Store::open(paths.clone(), true).unwrap();
    fs::remove_file(&link).unwrap();
    symlink(dir.path(), &link).unwrap();
    assert_eq!(store.unchanged(), Err(DisplayError::Conflict));
}

#[test]
fn refuse_redirected_display_files_and_hardlinks() {
    let (dir, paths) = config();
    let config = paths.niri.join("config.kdl");
    let conf = paths.niri.join("conf");
    let target = conf.join("display-settings.kdl");
    symlink(dir.path(), &conf).unwrap();
    assert!(Store::open(paths.clone(), true).is_err());
    fs::remove_file(&conf).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&conf).unwrap();
    symlink(&config, &target).unwrap();
    assert!(Store::open(paths.clone(), true).is_err());
    fs::remove_file(&target).unwrap();
    let other = dir.join("other");
    fs::write(&other, "// untouched\n").unwrap();
    fs::hard_link(&other, &target).unwrap();
    assert!(Store::open(paths, true).is_err());
    assert_eq!(fs::read_to_string(other).unwrap(), "// untouched\n");
}

#[test]
fn resolve_one_relative_root_only_and_reject_second_or_intermediate_links() {
    let (dir, mut paths) = config();
    let actual = paths.niri.clone();
    let root = actual.file_name().unwrap();
    let alias = dir.join("visible");
    let second = dir.join("second");
    symlink(root, &alias).unwrap();
    symlink("visible", &second).unwrap();
    paths.niri = second;
    assert!(Store::open(paths.clone(), true).is_err());
    let parent = dir.join("parent");
    symlink(dir.path(), &parent).unwrap();
    paths.niri = parent.join(root);
    assert!(Store::open(paths.clone(), true).is_err());
    paths.niri = alias;
    assert!(Store::open(paths, true).is_ok());
}

#[test]
fn recovery_cannot_overwrite_an_identical_replacement_after_publication() {
    let (_dir, paths) = config();
    let mut store = Store::open(paths.clone(), true).unwrap();
    let mut output = sample();
    let mut plan = plan("", output.clone(), |next| next.scale = 1.5).unwrap();
    let desired = store.desired(store.merge(&plan).unwrap());
    output.logical.as_mut().unwrap().scale = 1.5;
    plan.outputs.insert(output.name.clone(), output);
    let edits = plan.undo_edits(&plan.outputs).unwrap();
    let record = store.save(&desired, edits, &plan.after, false).unwrap();
    store
        .check_publication(&desired, &record, &plan.outputs, false)
        .unwrap();
    let target = paths.niri.join("conf/display-settings.kdl");
    let bytes = fs::read(&target).unwrap();
    crate::fs_safe::atomic_write_bytes_strict(&target, &bytes, 0o600, true).unwrap();
    assert_eq!(
        store.check_publication(&desired, &record, &plan.outputs, false),
        Err(DisplayError::Conflict)
    );
    assert_eq!(
        store.reverse_publication(&desired, record),
        Err(DisplayError::Conflict)
    );
    assert_eq!(fs::read(&target).unwrap(), bytes);
}
