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
