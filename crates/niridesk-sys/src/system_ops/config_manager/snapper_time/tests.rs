//! Offline documents cannot reach authorization. Exercise the same review
//! and stale-input checks without a live manager or private host settings.
use super::*;
use crate::fs_safe::transaction::PrivateStage;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

fn write(root: &Path, relative: &str, body: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

fn fixture() -> (PrivateStage, ConfigFilesManager) {
    let stage = PrivateStage::in_runtime("timer-review").unwrap();
    let root = stage.path();
    let manager = ConfigFilesManager {
        niri_dir: root.join("niri"),
        xdg_config_dir: root.join("config"),
        home_dir: root.join("home"),
        etc_dir: root.join("etc"),
        backups_root: root.join("history"),
    };
    fs::create_dir_all(root.join("etc/systemd/system")).unwrap();
    write(
        root,
        "usr/lib/systemd/system/snapper-timeline.timer",
        "[Timer]\nOnCalendar=hourly\n",
    );
    write(
        root,
        "usr/lib/systemd/system/snapper-timeline.service",
        "[Service]\nType=simple\nExecStart=/usr/lib/snapper/systemd-helper --timeline\n",
    );
    (stage, manager)
}

#[tokio::test]
async fn standalone_preview_without_helper_cannot_publish_or_enter_raw_editor() {
    let (stage, mgr) = fixture();
    let root = stage.path();
    let path = root.join(PATH.trim_start_matches('/'));
    assert!(super::super::backups::is_sensitive_etc_path(&path));
    let mut wrong = entry(&mgr);
    wrong.path.set_file_name("70-other.conf");
    assert!(mgr.verify_safe_entry_path(&wrong).is_err());
    let mut wrong = entry(&mgr);
    wrong.id = "etc.other".to_owned();
    wrong.requires_polkit = false;
    wrong.read_only = true;
    assert!(mgr.verify_safe_entry_path(&wrong).is_err());
    let current = mgr.review_snapper_time().unwrap();
    assert!(!current.has_helper() && !current.can_undo());
    assert_eq!(current.saved(), Schedule::Default);
    assert!(matches!(
        current.preview(Selection::Set(Schedule::Default)),
        Err(Problem::NoChange)
    ));
    assert!(current.preview(Selection::Undo).is_err());
    let selection = Selection::Set(Schedule::Daily {
        hour: 13,
        minute: 17,
    });
    let plan = current.preview(selection).unwrap();
    assert_eq!(plan.after().calendar().as_deref(), Some("*-*-* 13:17:00"));
    assert_eq!(
        mgr.apply_snapper_time(plan).await.err(),
        Some(Problem::MissingHelper)
    );
    assert!(!path.exists() && !root.join("history").exists());
    let existing = Schedule::Hourly { minute: 15 }.render().unwrap();
    write(root, PATH.trim_start_matches('/'), &existing);
    assert_eq!(
        mgr.apply_snapper_time(current.preview(selection).unwrap())
            .await
            .err(),
        Some(Problem::Changed)
    );
    assert!(mgr.open_document(TARGET.id()).is_err());
    assert!(
        !mgr.catalog()
            .iter()
            .any(|entry| entry.id == TARGET.id() || entry.path == path)
    );
    let next = mgr.review_snapper_time().unwrap();
    assert_eq!(next.saved(), Schedule::Hourly { minute: 15 });
    assert!(next.preview(Selection::Set(Schedule::Default)).is_ok());
    assert_eq!(fs::read_to_string(path).unwrap(), existing);
}

#[test]
fn reject_private_ambiguous_or_redirected_files_without_creating_history() {
    let (stage, mgr) = fixture();
    let root = stage.path();
    let name = PATH.trim_start_matches('/');
    let path = root.join(name);
    write(root, name, "# foreign\n[Timer]\nOnCalendar=daily\n");
    assert_eq!(mgr.review_snapper_time().err(), Some(Problem::Conflict));
    let valid = Schedule::Daily { hour: 1, minute: 5 }.render().unwrap();
    write(root, name, &valid);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(mgr.review_snapper_time().is_err());
    fs::remove_file(&path).unwrap();
    write(root, "foreign", &valid);
    symlink(root.join("foreign"), &path).unwrap();
    assert!(mgr.review_snapper_time().is_err());
    assert_eq!(fs::read_to_string(root.join("foreign")).unwrap(), valid);
    fs::remove_file(path).unwrap();
    assert!(!root.join("history").exists());
}
