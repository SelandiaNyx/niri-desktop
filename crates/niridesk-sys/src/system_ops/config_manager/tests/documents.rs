//! Real file transactions in a fresh private tree. No host configuration
//! or authorization agent. Exercise concurrent editors, symlink replacement,
//! reversible creation, and separation of preview-only historical backups.

mod niri;
mod pacman;

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use super::super::{ConfigFilesManager, SystemOpsError, create_config_backup_bytes};
use crate::net_advanced::environment_file::{Kind, Snapshot};
use crate::system_ops::{TempStageDir, create_unique_stage_dir};

struct Test {
    _scratch: TempStageDir,
    root: PathBuf,
    mgr: ConfigFilesManager,
}

const ID: &str = "app.alacritty";
const FIRST: &str = "[window]\r\nopacity = 0.5\r\n# 手写值";
const NEXT: &str = "[window]\nopacity = 0.9\n";

impl Test {
    fn new() -> Self {
        let scratch = create_unique_stage_dir("nd-document").unwrap();
        let root = scratch.0.join("home user ' $&%\\");
        let xdg = root.join("config");
        fs::create_dir_all(&xdg).unwrap();
        fs::create_dir_all(root.join("etc")).unwrap();
        let mgr = ConfigFilesManager::new(xdg.join("niri"), &xdg, root.join("history"))
            .with_home_dir(&root)
            .with_etc_root(root.join("etc"));
        Self {
            _scratch: scratch,
            root,
            mgr,
        }
    }
    fn file(&self) -> PathBuf {
        let path = self.mgr.find_entry(ID).unwrap().path;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, FIRST).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        path
    }
}

#[tokio::test]
async fn exact_revision_only_preserve_permissions_and_never_replay_undo() {
    let fx = Test::new();
    let file = fx.file();
    let mgr = &fx.mgr;
    let baseline = mgr.open_document(ID).unwrap();
    assert_eq!(baseline.text(), FIRST);
    let changed = mgr.save_document(&baseline, NEXT).await.unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(changed.undo_text(), Some(Some(FIRST)));
    assert!(
        matches!(mgr.save_document(&baseline,NEXT).await,Err(SystemOpsError::Io(e)) if e.kind()==ErrorKind::AlreadyExists)
    );
    // An invalid proposal cannot evict another revision's successful undo.
    assert!(
        mgr.save_document(&changed, "[window]\na=1\na=2\n")
            .await
            .is_err()
    );
    assert_eq!(mgr.list_backups(ID).len(), 1);
    let restored = mgr.undo_document(&changed).await.unwrap();
    assert_eq!(restored.text(), FIRST);
    assert!(restored.exists() && !restored.can_undo());
    assert!(mgr.undo_document(&changed).await.is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), FIRST);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let later = mgr.save_document(&restored, NEXT).await.unwrap();
    let nested = fx.root.join("copy");
    fs::copy(&file, &nested).unwrap();
    fs::rename(nested, &file).unwrap();
    assert!(mgr.undo_document(&later).await.is_err());
    assert!(!mgr.open_document(ID).unwrap().can_undo());
    assert_eq!(fs::read_to_string(file).unwrap(), NEXT);
}

#[tokio::test]
async fn no_file_is_distinct_from_empty_and_cancelled_edits() {
    let fx = Test::new();
    let doc = fx.mgr.open_document(ID).unwrap();
    assert!(doc.text().is_empty() && !doc.exists());
    assert!(!doc.entry().path.parent().unwrap().exists());
    assert!(!fx.root.join("history").exists());
    let first = fx.mgr.save_document(&doc, "").await.unwrap();
    assert!(first.exists());
    assert_eq!(first.undo_text(), Some(None));
    assert_eq!(
        fs::metadata(&doc.entry().path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let unchanged = fx.mgr.save_document(&first, "").await.unwrap();
    assert_eq!(unchanged.undo_text(), Some(None));
    assert!(!fx.mgr.undo_document(&first).await.unwrap().exists());
    assert!(!doc.entry().path.exists());
}

#[tokio::test]
async fn creation_race_parent_and_cross_manager_rebinding_fail_closed() {
    let fx = Test::new();
    let first = fx.mgr.open_document(ID).unwrap();
    let path = fx.file();
    assert!(fx.mgr.save_document(&first, NEXT).await.is_err());
    let file = fx.mgr.open_document(ID).unwrap();
    let other = Test::new();
    assert!(other.mgr.save_document(&file, NEXT).await.is_err());
    let moved = fx.root.join("moved");
    fs::rename(path.parent().unwrap(), &moved).unwrap();
    symlink(&moved, path.parent().unwrap()).unwrap();
    assert!(fx.mgr.save_document(&file, NEXT).await.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), FIRST);
}

#[tokio::test]
async fn broken_receipt_cannot_destroy_a_file_or_cross_into_another_editor() {
    let fx = Test::new();
    let file = fx.file();
    let baseline = fx.mgr.open_document(ID).unwrap();
    let edited = fx.mgr.save_document(&baseline, NEXT).await.unwrap();
    let path = fx
        .root
        .join("history/documents")
        .join(&edited.0.key)
        .join("latest.json");
    fs::write(&path, b"{").unwrap();
    let unsafe_doc = fx.mgr.open_document(ID).unwrap();
    assert!(!unsafe_doc.can_undo());
    assert!(fx.mgr.undo_document(&edited).await.is_err());
    assert!(fx.mgr.save_document(&unsafe_doc, FIRST).await.is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), NEXT);
    let clean = fx.mgr.open_document("app.zed").unwrap();
    assert!(fx.mgr.save_document(&clean, "{}").await.unwrap().can_undo());
}

#[tokio::test]
async fn original_env_revision_is_shared_across_raw_and_structured_paths() {
    let fx = Test::new();
    let mgr = &fx.mgr;
    let id = "app.niridesk_proxy";
    let blank = mgr.open_document(id).unwrap();
    let path = &blank.entry().path;
    let first = "HTTP_PROXY=http://localhost:8143\n";
    let second = "HTTP_PROXY=http://localhost:9230\n";
    let editor = mgr.save_document(&blank, first).await.unwrap();
    let structured = Snapshot::at(Kind::Proxy, path).unwrap();
    assert_eq!(structured.undo_text(), Some(None));
    let edited = structured.save(Some(second.into())).unwrap();
    assert!(mgr.undo_document(&editor).await.is_err());
    assert!(mgr.save_document(&editor, first).await.is_err());
    let now = mgr.open_document(id).unwrap();
    assert_eq!(now.undo_text(), Some(Some(first)));
    assert_eq!(mgr.undo_document(&now).await.unwrap().text(), first);
    assert!(edited.undo().is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), first);
    let after = mgr
        .save_document(&mgr.open_document(id).unwrap(), second)
        .await
        .unwrap();
    assert_eq!(after.text(), second);
    assert_eq!(
        Snapshot::at(Kind::Proxy, path)
            .unwrap()
            .undo()
            .unwrap()
            .text(),
        first
    );
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn legacy_zram_backup_cannot_cross_into_either_target() {
    let fx = Test::new();
    let mgr = &fx.mgr;
    let main = fx.root.join("etc/systemd/zram-generator.conf");
    fs::create_dir_all(main.parent().unwrap()).unwrap();
    fs::write(&main, b"[zram1]\n").unwrap();
    let archive = create_config_backup_bytes(&mgr.backups_root, "etc.zram", b"[zram0]\n").unwrap();
    let old = mgr.open_document("etc.zram").unwrap();
    let new = mgr.open_document("etc.zram_niridesk").unwrap();
    assert!(old.entry().read_only && new.entry().requires_polkit);
    assert_eq!(
        mgr.read_backup_preview(&old, &archive).unwrap(),
        "[zram0]\n"
    );
    assert!(mgr.read_backup_preview(&new, &archive).is_err());
    assert!(mgr.undo_document(&old).await.is_err());
    assert!(mgr.undo_document(&new).await.is_err());
    assert!(mgr.save_document(&old, "[zram0]\n").await.is_err());
    assert!(mgr.save_document(&new, "[zram0]\n").await.is_err());
    let mut forged = archive.clone();
    forged.backup_path = main.clone();
    assert!(mgr.read_backup_preview(&old, &forged).is_err());
    fs::remove_file(&archive.backup_path).unwrap();
    symlink(&main, &archive.backup_path).unwrap();
    assert!(mgr.read_backup_preview(&old, &archive).is_err());
    assert_eq!(fs::read_to_string(main).unwrap(), "[zram1]\n");
    assert!(!new.entry().path.exists());
}

#[tokio::test]
async fn niri_checkout_link_is_supported_but_cannot_be_redirected() {
    let fx = Test::new();
    let root = fx.root.join("niri-repo");
    let link = &fx.mgr.niri_dir;
    fs::create_dir(&root).unwrap();
    fs::write(root.join("config.kdl"), "layout { gaps 4; }\n").unwrap();
    symlink(&root, link).unwrap();
    let doc = fx.mgr.open_document("niri.config").unwrap();
    let target = "layout { gaps 8; }\n";
    if crate::system_ops::command_in_path("niri") {
        let edited = fx.mgr.save_document(&doc, target).await.unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(root.join("config.kdl")).unwrap(), target);
        fx.mgr.undo_document(&edited).await.unwrap();
    } else {
        assert!(fx.mgr.save_document(&doc, target).await.is_err());
    }
    let before = fx.mgr.open_document("niri.config").unwrap();
    fs::remove_file(link).unwrap();
    let alt = fx.root.join("other-repo");
    fs::create_dir(&alt).unwrap();
    symlink(&alt, link).unwrap();
    assert!(fx.mgr.save_document(&before, target).await.is_err());
    assert!(!alt.join("config.kdl").exists());
}

#[tokio::test]
async fn syntax_only_validation_does_not_execute_startup_contents() {
    let fx = Test::new();
    let sentinel = fx.root.join("would-run");
    let payload = format!("echo hit > \"{}\"\n", sentinel.display());
    let doc = fx.mgr.open_document("app.bashrc").unwrap();
    fx.mgr
        .validate_proposed_content(&doc.entry().id, &payload)
        .await
        .unwrap();
    assert!(!sentinel.exists());
    assert!(fx.mgr.save_document(&doc, "if [[\n").await.is_err());
    assert!(!doc.entry().path.exists());
}

#[tokio::test]
async fn review_cannot_follow_a_byte_identical_replacement_or_another_inverse() {
    let fx = Test::new();
    let file = fx.file();
    let mgr = &fx.mgr;
    let first = mgr.open_document(ID).unwrap();
    mgr.validate_document(&first, NEXT).await.unwrap();
    let moved = fx.root.join("copy.toml");
    fs::copy(&file, &moved).unwrap();
    fs::rename(&moved, &file).unwrap();
    let second = mgr.open_document(ID).unwrap();
    assert_eq!(first.text(), second.text());
    assert!(!first.same_revision(&second));
    assert!(mgr.validate_document(&first, NEXT).await.is_err());
    let saved = mgr.save_document(&second, NEXT).await.unwrap();
    mgr.validate_undo_document(&saved).await.unwrap();
    let dir = fx.root.join("history/documents").join(&saved.0.key);
    fs::rename(dir.join("latest.json"), dir.join("moved.json")).unwrap();
    assert!(!saved.same_revision(&mgr.open_document(ID).unwrap()));
    assert!(mgr.validate_undo_document(&saved).await.is_err());
    assert!(mgr.validate_document(&saved, FIRST).await.is_err());
    assert!(mgr.save_document(&saved, FIRST).await.is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), NEXT);
}

#[tokio::test]
async fn inactive_kdl_module_cannot_hide_invalid_content_from_root_validation() {
    let fx = Test::new();
    fs::create_dir_all(fx.mgr.niri_dir()).unwrap();
    fs::write(fx.mgr.niri_dir().join("config.kdl"), "layout { gaps 4; }\n").unwrap();
    let doc = fx.mgr.open_document("niri.local").unwrap();
    assert!(fx.mgr.save_document(&doc, "input {\n").await.is_err());
    assert!(!doc.entry().path.exists());
    if crate::system_ops::command_in_path("niri") {
        let created = fx
            .mgr
            .save_document(&doc, "layout { gaps 6; }\n")
            .await
            .unwrap();
        assert!(!fx.mgr.undo_document(&created).await.unwrap().exists());
    }
}
