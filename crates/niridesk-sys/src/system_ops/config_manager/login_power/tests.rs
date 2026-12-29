//! Synthetic systemd hierarchy. No fixture can elevate, publish a journal
//! or read runtime dependencies via a file-only review.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use std::{fs, os::unix::fs::PermissionsExt};

fn files(root: &Path) -> ConfigFilesManager {
    ConfigFilesManager::new(root.join("niri"), root.join("config"), root.join("state"))
        .with_home_dir(root.join("home"))
        .with_etc_root(root.join("etc"))
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

#[tokio::test]
async fn dedicated_review_never_enters_catalog_or_promotes_a_fixture() {
    let scratch = create_unique_stage_dir("nd-login").unwrap();
    let root = &scratch.0;
    let files = files(root);
    let path = PATH.trim_start_matches('/');
    assert!(files.review_login_power().is_err());
    fs::create_dir_all(root.join("etc/systemd")).unwrap();
    let empty = files.review_login_power().unwrap();
    assert!(!empty.has_files());
    assert!(!root.join(path).exists());
    let change = Selection::Set(Key::Power, Action::Lock);
    assert!(empty.preview(change).unwrap().create);
    assert_eq!(
        files.apply_login_power(&empty, change).await.err(),
        Some(Problem::Unsafe)
    );
    let original = "[Login]\nHandlePowerKey=suspend\n# unchanged\n";
    write(root, path, original);
    assert!(
        !files
            .catalog()
            .iter()
            .any(|e| e.id == TARGET.id() || e.path == root.join(path))
    );
    assert!(files.open_document(TARGET.id()).is_err());
    assert!(files.read_config_text(TARGET.id()).is_err());
    let view = files.review_login_power().unwrap();
    assert!(view.has_files());
    assert!(view.preview(Selection::Undo).is_err());
    assert_eq!(
        view.preview(change),
        Ok(Change {
            key: Key::Power,
            local_before: Some(Action::Suspend),
            local_after: Some(Action::Lock),
            configured_before: Some(Action::Suspend),
            configured_after: Some(Action::Lock),
            create: false,
            remove: false,
        })
    );
    assert!(
        view.preview(Selection::Set(Key::External, Action::Ignore))
            .is_err()
    );
    assert!(
        view.preview(Selection::Set(Key::Power, Action::Suspend))
            .is_err()
    );
    write(
        root,
        "run/systemd/logind.conf.d/90-local.conf",
        "[Login]\nHandlePowerKey=poweroff\n",
    );
    let after = files.review_login_power().unwrap();
    assert_eq!(after.configured(Key::Power), Some(Action::Poweroff));
    assert_eq!(after.preview(change), Err(Problem::Overridden));
    assert!(
        after
            .preview(Selection::Set(Key::Lid, Action::Lock))
            .is_ok()
    );
    assert_eq!(
        files.apply_login_power(&view, change).await.err(),
        Some(Problem::Changed)
    );
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), original);
    assert!(!root.join("state").exists());
}

#[test]
fn ambiguous_private_and_inaccessible_files_remain_distinguishable() {
    let scratch = create_unique_stage_dir("nd-login").unwrap();
    let root = &scratch.0;
    let files = files(root);
    let path = PATH.trim_start_matches('/');
    for (content, problem) in [
        ("[Login]\n[Login]\n", Problem::Ambiguous),
        ("[Login]\n# password=secret\n", Problem::Private),
        ("[Login]\nHandlePowerKey=maybe\n", Problem::Unsupported),
    ] {
        write(root, path, content);
        assert_eq!(files.review_login_power().err(), Some(problem));
    }
    fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(files.review_login_power().err(), Some(Problem::Unsafe));
}
