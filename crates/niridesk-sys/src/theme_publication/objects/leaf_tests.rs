//! Shared raw and structured Niri history. All inputs are synthetic
//! scratch trees. Validation uses only Niri's offline parser.

use super::super::tests::fixture;
use super::tests::manager;
use super::*;
use DesktopField::{Animations, Cursor, Size};
use DesktopFile::Niri;
use std::{fs, os::unix::fs::symlink, path::Path};

const ORIGINAL: &str =
    "// mine\ncursor {\n    xcursor-theme \"Original\"\n    xcursor-size 24\n}\n";
const ANIMATION: &str = "// custom\nanimations {\n    slowdown 1.3\n}\n";
fn contents(root: &Path) {
    fs::create_dir_all(root.join("conf")).unwrap();
    fs::write(root.join("conf/input.kdl"), ORIGINAL).unwrap();
    fs::write(root.join("conf/desktop-settings.kdl"), ANIMATION).unwrap();
    fs::write(
        root.join("config.kdl"),
        "include \"conf/input.kdl\"\ninclude \"conf/desktop-settings.kdl\"\n",
    )
    .unwrap();
}

#[tokio::test]
async fn linked_pointer_and_motion_bind_their_own_leaves_and_shared_graph() {
    let (ws, roots, _) = fixture();
    let dir = ws.join("deployment & ' values/niri");
    contents(&dir);
    fs::create_dir_all(&roots.config).unwrap();
    let link = roots.config.join("niri");
    symlink(&dir, &link).unwrap();
    let mgr = manager(&roots);
    let input = dir.join("conf/input.kdl");
    let desktop = dir.join("conf/desktop-settings.kdl");
    let inspect = |field, value| FileReview::open(&mgr, Niri, field, value).unwrap().unwrap();
    let stale = inspect(Animations, Some("0"));
    let size = inspect(Size, Some("32"));
    assert_eq!(size.linked_path(), Some(input.as_path()));
    size.validate().await.unwrap();
    size.commit().await.unwrap();
    assert_eq!(
        fs::read_to_string(&input).unwrap(),
        ORIGINAL.replace("24", "32")
    );
    assert!(stale.commit().await.is_err());
    let motion = inspect(Animations, Some("0"));
    assert_eq!(motion.linked_path(), Some(desktop.as_path()));
    motion.validate().await.unwrap();
    motion.commit().await.unwrap();
    assert_eq!(
        fs::read_to_string(&desktop).unwrap(),
        ANIMATION.replace("    slowdown", "    off\n    slowdown")
    );
    inspect(Animations, None).commit().await.unwrap();
    inspect(Size, None).commit().await.unwrap();
    assert_eq!(fs::read_to_string(&input).unwrap(), ORIGINAL);
    assert_eq!(fs::read_to_string(&desktop).unwrap(), ANIMATION);
    let changed = inspect(Size, Some("48"));
    fs::rename(&link, ws.join("first link")).unwrap();
    symlink(&dir, &link).unwrap();
    assert!(changed.commit().await.is_err());
    assert_eq!(fs::read_to_string(input).unwrap(), ORIGINAL);
}

#[tokio::test]
async fn raw_and_structured_undo_share_one_receipt_but_never_undo_another_field() {
    let (_ws, roots, _) = fixture();
    let dir = roots.config.join("niri");
    contents(&dir);
    let mgr = manager(&roots);
    let undo = |field| FileReview::recovery(&mgr, Niri, field).unwrap();
    let save = FileReview::prepare(&mgr, Niri, Size, "32").unwrap();
    save.validate().await.unwrap();
    save.commit().await.unwrap();
    let doc = mgr.open_document("niri.input").unwrap();
    assert_eq!(doc.undo_text(), Some(Some(ORIGINAL)));
    assert!(undo(Cursor).is_none());
    let stale = undo(Size).unwrap();
    let doc = mgr.undo_document(&doc).await.unwrap();
    assert_eq!(doc.text(), ORIGINAL);
    assert!(stale.commit().await.is_err());

    let next = ORIGINAL.replace("24", "36");
    mgr.save_document(&doc, &next).await.unwrap();
    undo(Size).unwrap().commit().await.unwrap();
    let doc = mgr.open_document("niri.input").unwrap();
    assert_eq!(doc.text(), ORIGINAL);

    let many = next.replace("Original", "Handpicked");
    let latest = mgr.save_document(&doc, &many).await.unwrap();
    assert!(undo(Size).is_none() && undo(Cursor).is_none());
    assert_eq!(latest.undo_text(), Some(Some(ORIGINAL)));
    assert_eq!(
        fs::read_to_string(dir.join("conf/input.kdl")).unwrap(),
        many
    );
}

#[tokio::test]
async fn absent_optional_leaf_is_created_and_undo_restores_absence() {
    let (_ws, roots, _) = fixture();
    let dir = roots.config.join("niri");
    fs::create_dir_all(dir.join("conf")).unwrap();
    fs::write(
        dir.join("config.kdl"),
        "include optional=true \"conf/input.kdl\"\n",
    )
    .unwrap();
    let mgr = manager(&roots);
    let edit = FileReview::prepare(&mgr, Niri, Size, "40").unwrap();
    assert!(edit.creates_file());
    edit.validate().await.unwrap();
    edit.commit().await.unwrap();
    assert_eq!(
        mgr.open_document("niri.input").unwrap().undo_text(),
        Some(None)
    );
    let undo = FileReview::recovery(&mgr, Niri, Size).unwrap().unwrap();
    assert!(undo.removes_file());
    undo.validate().await.unwrap();
    undo.commit().await.unwrap();
    assert!(!dir.join("conf/input.kdl").exists());
}

#[tokio::test]
async fn sibling_with_an_invalid_niri_directive_blocks_commit_and_preview() {
    let (_ws, roots, _) = fixture();
    let dir = roots.config.join("niri");
    contents(&dir);
    fs::write(
        dir.join("conf/desktop-settings.kdl"),
        "invalid-for-niri 4\n",
    )
    .unwrap();
    let mgr = manager(&roots);
    let edit = FileReview::prepare(&mgr, Niri, Size, "32").unwrap();
    assert!(edit.validate().await.is_err());
    assert!(edit.commit().await.is_err());
    assert_eq!(
        fs::read_to_string(dir.join("conf/input.kdl")).unwrap(),
        ORIGINAL
    );
}
