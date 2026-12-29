//! Exercise typed and raw views in a temporary /etc and kbd tree. No
//! host files, shell, privileged calls or live input devices are involved.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

fn write(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}
fn setup(root: &Path) -> ConfigFilesManager {
    write(root, "usr/share/kbd/keymaps/pc/us.map", "mock");
    write(root, "usr/share/kbd/keymaps/pc/de.map", "mock");
    write(root, "usr/share/kbd/consolefonts/lat9.psfu.gz", "mock");
    fs::create_dir(root.join("etc")).unwrap();
    ConfigFilesManager::new(root.join("niri"), root.join("cfg"), root.join("history"))
        .with_home_dir(root.join("home"))
        .with_etc_root(root.join("etc"))
}

#[tokio::test]
async fn raw_and_structured_reviews_share_the_revision_and_closed_choices() {
    let scratch = create_unique_stage_dir("nd-regional").unwrap();
    let root = &scratch.0;
    let files = setup(root);
    let id = SystemTarget::Console.id();
    let empty = files.review_regional(Field::Keymap).unwrap();
    assert!(empty.change(Field::Keymap, Some("us")).unwrap().creates());
    assert!(empty.change(Field::Keymap, Some("missing")).is_err());
    assert!(empty.undo().is_none());
    assert!(!root.join("etc/vconsole.conf").exists());
    let old = "# note\nKEYMAP=us\nXKBLAYOUT=fr\n";
    write(root, "etc/vconsole.conf", old);
    let view = files.review_regional(Field::Keymap).unwrap();
    assert_eq!(view.choices(Field::Font).unwrap(), ["lat9"]);
    let change = view.change(Field::Keymap, Some("de")).unwrap();
    assert_eq!(change.before(), Some("us"));
    assert_eq!(change.after(), Some("de"));
    assert!(!change.undo() && !change.creates() && !change.removes());
    let raw = files.open_document(id).unwrap();
    assert!(change.file.same_revision(&raw));
    assert!(raw.entry().requires_polkit);
    let next = old.replace("us", "de");
    files.validate_document(&raw, &next).await.unwrap();
    for bad in [
        old.replace("fr", "en"),
        old.replace("us", "bad"),
        format!("{next}FONT=lat9\n"),
    ] {
        assert!(files.validate_document(&raw, &bad).await.is_err());
    }
    // Replacing a resource first invalidates the raw review. A subsequent
    // config rewrite, even of equivalent text, also invalidates the card.
    fs::rename(
        root.join("usr/share/kbd/keymaps/pc/de.map"),
        root.join("saved"),
    )
    .unwrap();
    write(root, "usr/share/kbd/keymaps/pc/de.map", "mock");
    assert!(files.validate_document(&raw, &next).await.is_err());
    fs::rename(root.join("etc/vconsole.conf"), root.join("original")).unwrap();
    write(root, "etc/vconsole.conf", old);
    assert!(files.apply_regional(change).await.is_err());
    assert_eq!(
        fs::read_to_string(root.join("etc/vconsole.conf")).unwrap(),
        old
    );
}

#[test]
fn ambiguous_unsupported_and_unreadable_are_not_defaults() {
    let scratch = create_unique_stage_dir("nd-regional").unwrap();
    let root = &scratch.0;
    let files = setup(root);
    write(root, "etc/locale.conf", [0xff]);
    write(root, "etc/vconsole.conf", "KEYMAP=us\nFONT=unknown\n");
    assert!(files.review_regional(Field::Language).is_err());
    let view = files.review_regional(Field::Keymap).unwrap();
    assert_eq!(view.choices(Field::Font), Err(Issue::NotInstalled));
    assert!(view.change(Field::Keymap, Some("de")).is_ok());
    write(root, "etc/locale.conf", "LANG=C\nLC_TIME=C\n");
    write(root, "etc/vconsole.conf", vec![b'a'; regional::LIMIT + 1]);
    assert_eq!(
        files
            .review_regional(Field::Language)
            .unwrap()
            .current(Field::Language),
        Some("C")
    );
    assert!(files.review_regional(Field::Keymap).is_err());
    write(root, "etc/vconsole.conf", "KEYMAP=us\nKEYMAP=de\n");
    assert_eq!(
        files.review_regional(Field::Font).err(),
        Some(Issue::Duplicate)
    );
    assert!(
        files
            .open_document(SystemTarget::Console.id())
            .unwrap()
            .entry()
            .read_only
    );
    fs::remove_file(root.join("etc/vconsole.conf")).unwrap();
    symlink("locale.conf", root.join("etc/vconsole.conf")).unwrap();
    assert!(files.review_regional(Field::Font).is_err());
    assert!(!root.join("history").exists());
}
