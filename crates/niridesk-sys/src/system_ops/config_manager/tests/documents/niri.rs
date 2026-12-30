//! Exercise checkout-link identity and active include membership with a
//! synthetic installation only. No Niri socket, activation or user files.

use super::*;

const LAYOUT: &str = "niri.desktop_settings";
const ORIGINAL: &str = "layout { gaps 4; }\n";
const PROPOSED: &str = "layout { gaps 8; }\n";
const CONF: &str = "include \"conf/desktop-settings.kdl\"\ninclude \"conf/input.kdl\"\ninclude optional=true \"conf/local.kdl\"\n";

fn installation() -> (Test, PathBuf) {
    let fx = Test::new();
    let root = fx.root.join("checkout");
    fs::create_dir_all(root.join("conf")).unwrap();
    fs::write(root.join("config.kdl"), CONF).unwrap();
    fs::write(root.join("conf/desktop-settings.kdl"), ORIGINAL).unwrap();
    fs::write(root.join("conf/input.kdl"), "// keyboard\n").unwrap();
    symlink("../checkout", fx.mgr.niri_dir()).unwrap();
    (fx, root)
}

fn relink(fx: &Test) {
    let replacement = fx.root.join("replacement");
    symlink("../checkout", &replacement).unwrap();
    fs::rename(replacement, fx.mgr.niri_dir()).unwrap();
}

#[tokio::test]
async fn equal_destinations_do_not_transfer_pending_reviews_or_undo() {
    let (fx, root) = installation();
    let before = fx.mgr.open_document(LAYOUT).unwrap();
    assert!(before.niri_leaf().is_some());
    assert!(
        fx.mgr
            .open_document("niri.input")
            .unwrap()
            .niri_leaf()
            .is_some()
    );
    relink(&fx);
    let fresh = fx.mgr.open_document(LAYOUT).unwrap();
    assert!(!before.same_revision(&fresh));
    assert!(fx.mgr.save_document(&before, PROPOSED).await.is_err());
    if !crate::system_ops::command_in_path("niri") {
        return;
    }
    let saved = fx.mgr.save_document(&fresh, PROPOSED).await.unwrap();
    assert!(saved.can_undo());
    relink(&fx);
    assert!(!fx.mgr.open_document(LAYOUT).unwrap().can_undo());
    assert!(fx.mgr.undo_document(&saved).await.is_err());
    assert_eq!(
        fs::read_to_string(root.join("conf/desktop-settings.kdl")).unwrap(),
        PROPOSED
    );
}

#[test]
fn chained_links_and_ambiguous_lexical_targets_never_grant_access() {
    let (fx, root) = installation();
    let linked = fx.root.join("indirect");
    symlink(root, &linked).unwrap();
    for name in ["../indirect", "../missing/../checkout"] {
        fs::remove_file(fx.mgr.niri_dir()).unwrap();
        symlink(name, fx.mgr.niri_dir()).unwrap();
        for id in ["niri.config", LAYOUT, "niri.input"] {
            assert!(fx.mgr.open_document(id).is_err());
        }
    }
}

#[tokio::test]
async fn member_identity_and_negative_slots_are_part_of_the_review() {
    let (fx, root) = installation();
    let old = fx.mgr.open_document(LAYOUT).unwrap();
    let twin = fx.root.join("twin");
    let input = root.join("conf/input.kdl");
    fs::copy(&input, &twin).unwrap();
    fs::rename(twin, &input).unwrap();
    assert!(!old.same_revision(&fx.mgr.open_document(LAYOUT).unwrap()));
    assert!(fx.mgr.save_document(&old, PROPOSED).await.is_err());
    let current = fx.mgr.open_document(LAYOUT).unwrap();
    let slot = fx.mgr.open_document("niri.local").unwrap();
    assert!(!slot.exists() && slot.niri_leaf().is_some());
    if !crate::system_ops::command_in_path("niri") {
        return;
    }
    let created = fx.mgr.save_document(&slot, "// manual\n").await.unwrap();
    assert!(created.can_undo());
    assert!(fx.mgr.save_document(&current, PROPOSED).await.is_err());
    let removed = fx.mgr.undo_document(&created).await.unwrap();
    assert!(!removed.exists() && removed.niri_leaf().is_some());
    assert_eq!(
        fs::read_to_string(root.join("conf/desktop-settings.kdl")).unwrap(),
        ORIGINAL
    );
}

#[tokio::test]
async fn display_trial_keeps_other_kdl_writers_out_of_the_watched_tree() {
    use crate::managed_file::{DirectoryLock, open_dir};
    if !crate::system_ops::command_in_path("niri") {
        return;
    }
    let (fx, root) = installation();
    let doc = fx.mgr.open_document(LAYOUT).unwrap();
    let trial = DirectoryLock::acquire(open_dir(&root).unwrap()).unwrap();
    assert!(fx.mgr.save_document(&doc, PROPOSED).await.is_err());
    assert!(!fx.mgr.backups_root.exists());
    assert_eq!(
        fs::read_to_string(root.join("conf/desktop-settings.kdl")).unwrap(),
        ORIGINAL
    );
    drop(trial);
    let saved = fx.mgr.save_document(&doc, PROPOSED).await.unwrap();
    let trial = DirectoryLock::acquire(open_dir(&root).unwrap()).unwrap();
    assert!(fx.mgr.undo_document(&saved).await.is_err());
    drop(trial);
    assert_eq!(fx.mgr.undo_document(&saved).await.unwrap().text(), ORIGINAL);
}
