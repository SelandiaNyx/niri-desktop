//! Exercise real validation, receipts, symlinks and races in an isolated
//! installation. No compositor, display device or system session required.

use super::*;
use crate::system_ops::{TempStageDir, create_unique_stage_dir};
use std::{fs, os::unix::fs::symlink, path::PathBuf};

const ROOT: &str = "include optional=true \"conf/input.kdl\"\ninclude optional=true \"conf/desktop-settings.kdl\"\n";
const DESKTOP: &str = "// 标注\r\nlayout { gaps 11; focus-ring { width 2; active-color \"#33ff99\"; }; }\r\nspawn-at-startup \"nd-test-inert\" \"private-token\"";
const INPUT: &str = "cursor { xcursor-theme \"User\"; xcursor-size 37; }\ninput { keyboard { xkb { layout \"fr\"; options \"caps:escape\"; }; }; }\n";

struct Install {
    _temp: TempStageDir,
    root: PathBuf,
    mgr: ConfigFilesManager,
}

impl Install {
    fn new(letters: bool) -> Self {
        let dir = create_unique_stage_dir("nd-kdl-settings").unwrap();
        let config = dir.0.join("config");
        let root = dir.0.join("checkout & ' $%\\");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join("config.kdl"), ROOT).unwrap();
        if letters {
            fs::write(root.join(Group::Layout.relative()), DESKTOP).unwrap();
            fs::write(root.join(Group::Input.relative()), INPUT).unwrap();
        }
        let install = config.join("niri");
        symlink(&root, &install).unwrap();
        let mgr =
            ConfigFilesManager::new(install, &config, dir.0.join("history")).with_home_dir(&dir.0);
        Self {
            _temp: dir,
            root,
            mgr,
        }
    }
    async fn open(&self, group: Group) -> Snapshot {
        Snapshot::open(&self.mgr, group).await.unwrap()
    }
    fn source(&self, group: Group) -> String {
        fs::read_to_string(self.root.join(group.relative())).unwrap()
    }
    async fn change(&self, group: Group, k: Key, v: Value) -> Review {
        self.open(group)
            .await
            .prepare([(k, v)].into())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn full_forms_verify_the_combined_tree_then_undo_the_exact_linked_leaf() {
    let fx = Install::new(true);
    for group in [
        Group::Layout,
        Group::Input,
        Group::Overview,
        Group::Gestures,
        Group::Motion,
    ] {
        let old = fx.source(group);
        let snapshot = fx.open(group).await;
        let requested = group.keys().iter().map(|&k| (k, sample(k))).collect();
        let action = snapshot.prepare(requested).await.unwrap();
        assert_eq!(
            action.linked_destination(),
            Some(fx.root.join(group.relative()).as_path())
        );
        assert!(!action.creates_file() && !action.removes_file());
        assert_eq!(action.group(), group);
        assert_eq!(action.changes().len(), group.keys().len());
        assert_eq!(fx.source(group), old);
        assert!(!action.commit(None).await.unwrap());
        let next = fx.source(group);
        assert_ne!(next, old);
        if group.relative() == Group::Layout.relative() {
            assert!(next.contains("active-color \"#33ff99\""));
            assert!(next.contains("spawn-at-startup \"nd-test-inert\" \"private-token\""));
            assert_eq!(fx.source(Group::Input), INPUT);
        } else {
            assert!(next.contains("xcursor-size 37;"));
            assert!(next.contains("options \"caps:escape\";"));
            assert_eq!(fx.source(Group::Layout), DESKTOP);
        }
        let document = fx.mgr.open_document(group.catalog()).unwrap();
        assert_eq!(document.undo_text(), Some(Some(old.as_str())));
        let snapshot = fx.open(group).await;
        assert!(snapshot.can_review_undo());
        let undo = snapshot.recovery().await.unwrap();
        assert!(!undo.removes_file());
        assert!(!undo.commit(None).await.unwrap());
        assert_eq!(fx.source(group), old);
        assert!(!fx.open(group).await.can_review_undo());
    }
}

#[tokio::test]
async fn empty_optional_sibling_has_no_write_or_recovery_until_confirmed() {
    let fx = Install::new(false);
    let absent = fx.root.join(Group::Input.relative());
    let before = fx.open(Group::Input).await;
    assert!(!before.can_review_undo());
    assert!(matches!(
        before.prepare(Values::new()).await,
        Err(Issue::NoChange)
    ));
    let ignored = fx.change(Group::Gestures, ViewScroll, Number(0.)).await;
    assert!(ignored.creates_file());
    drop(ignored);
    assert!(!absent.exists());
    fx.change(Group::Gestures, WorkspaceSwitch, Number(0.))
        .await
        .commit(None)
        .await
        .unwrap();
    assert!(fx.source(Group::Input).contains("trigger-height 0"));
    assert!(!fx.open(Group::Input).await.can_review_undo());
    let undo = fx.open(Group::Gestures).await.recovery().await.unwrap();
    assert!(undo.removes_file());
    undo.commit(None).await.unwrap();
    assert!(!absent.exists());
}

#[tokio::test]
async fn raw_and_adjacent_card_receipts_cannot_reverse_extra_fields_or_comments() {
    let fx = Install::new(true);
    fx.change(Group::Overview, Zoom, Number(0.62))
        .await
        .commit(None)
        .await
        .unwrap();
    assert!(!fx.open(Group::Motion).await.can_review_undo());
    assert!(!fx.open(Group::Layout).await.can_review_undo());
    let id = Group::Overview.catalog();
    let first = fx.mgr.open_document(id).unwrap();
    let exact = first.text().replace("zoom 0.62", "zoom 0.64");
    let second = fx.mgr.save_document(&first, &exact).await.unwrap();
    assert!(fx.open(Group::Overview).await.can_review_undo());
    let other = exact
        .replace("zoom 0.64", "zoom 0.66")
        .replace("private-token", "different");
    let third = fx.mgr.save_document(&second, &other).await.unwrap();
    for group in [Group::Overview, Group::Layout, Group::Motion] {
        assert!(!fx.open(group).await.can_review_undo());
        assert!(matches!(
            fx.open(group).await.recovery().await,
            Err(Issue::NoUndo)
        ));
    }
    assert_eq!(third.undo_text(), Some(Some(exact.as_str())));
    assert_eq!(fx.source(Group::Overview), other);
}

#[tokio::test]
async fn stale_graph_equal_bytes_and_changed_link_do_not_authorize_writes() {
    let fx = Install::new(true);
    let change = fx.change(Group::Layout, Gaps, Number(15.)).await;
    let input = fx.root.join(Group::Input.relative());
    let replacement = fx.root.join("other");
    fs::write(&replacement, INPUT).unwrap();
    fs::rename(&replacement, &input).unwrap();
    assert!(change.commit(None).await.is_err());
    let proposal = fx.change(Group::Layout, Gaps, Number(15.)).await;
    symlink(&fx.root, &replacement).unwrap();
    fs::rename(&replacement, fx.mgr.niri_dir()).unwrap();
    assert!(proposal.commit(None).await.is_err());
    assert_eq!(fx.source(Group::Layout), DESKTOP);
    assert_eq!(fx.source(Group::Input), INPUT);
}

#[tokio::test]
async fn only_active_documents_with_valid_neighbors_can_be_reviewed() {
    let fx = Install::new(true);
    fs::write(
        fx.root.join(Group::Layout.relative()),
        "invalid-directive 4\n",
    )
    .unwrap();
    let input = fx.open(Group::Input).await;
    assert!(input.prepare([(Tap, On(true))].into()).await.is_err());
    assert_eq!(fx.source(Group::Input), INPUT);
    fs::write(fx.root.join("config.kdl"), "// not installed\n").unwrap();
    assert!(Snapshot::open(&fx.mgr, Group::Input).await.is_err());
    assert_eq!(fx.source(Group::Input), INPUT);
}
