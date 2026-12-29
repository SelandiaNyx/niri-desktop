//! File-only Studio review. No synthetic root may reach the system bus,
//! invoke the helper, publish a backup or authorize a raw document edit.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use std::{fs, os::unix::fs::PermissionsExt};

#[tokio::test]
async fn opt_in_only_and_alternate_roots_never_write() {
    let scratch = create_unique_stage_dir("nd-bluez").unwrap();
    let root = &scratch.0;
    let files = ConfigFilesManager::new(root.join("niri"), root.join("config"), root.join("state"))
        .with_home_dir(root.join("home"))
        .with_etc_root(root.join("etc"));
    let parent = root.join("etc/bluetooth");
    let config = parent.join("main.conf");
    fs::create_dir_all(&parent).unwrap();
    assert!(matches!(
        files.review_bluez_experimental().await,
        Err(Problem::MissingFile)
    ));
    assert!(!config.exists());
    for (example, error) in [
        (
            "[General]\nExperimental=true\n[General]\nName=x",
            Problem::Ambiguous,
        ),
        (
            "[General]\n#Experimental = false\n#SIRK=private",
            Problem::Private,
        ),
        ("[General]\nKernelExperimental=true", Problem::NoField),
    ] {
        fs::write(&config, example).unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(files.review_bluez_experimental().await.err(), Some(error));
    }
    let original = "[General]\n#Experimental = false\nOther = unknown\n";
    fs::write(&config, original).unwrap();
    assert!(
        !files
            .catalog()
            .iter()
            .any(|e| e.id == TARGET.id() || e.path == config)
    );
    assert!(files.open_document(TARGET.id()).is_err());
    assert!(files.read_config_text(TARGET.id()).is_err());
    let view = files.review_bluez_experimental().await.unwrap();
    assert_eq!(view.current(), Setting::Template);
    assert_eq!(view.next(), Setting::Enabled);
    assert_eq!(view.state(), State::Unverified);
    assert!(view.undo().is_none());
    assert_eq!(view.line(), "#Experimental = false");
    assert_eq!(view.change(false), Some("Experimental = true"));
    assert_eq!(view.change(true), None);
    assert!(view.file.entry().read_only);
    assert!(!view.file.entry().requires_polkit);
    for undo in [false, true] {
        assert_eq!(
            files.apply_bluez_experimental(&view, undo).await.err(),
            Some(Problem::Unsafe)
        );
    }
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    assert!(!root.join("state").exists());
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        files.review_bluez_experimental().await.err(),
        Some(Problem::Unsafe)
    );
}

#[test]
fn distinguishes_cancellation_from_rejected_writes_and_uncertain_outcomes() {
    for (message, issue) in [
        ("config-authorization-cancelled", Problem::Cancelled),
        ("config-helper-unavailable", Problem::HelperUnavailable),
        ("unknown", Problem::Unsafe),
    ] {
        assert_eq!(
            Problem::from(SystemOpsError::PermissionDenied(message.into())),
            issue
        );
    }
    assert_eq!(
        Problem::from(SystemOpsError::Io(ErrorKind::AlreadyExists.into())),
        Problem::Changed
    );
    assert_eq!(
        Problem::from(SystemOpsError::Io(ErrorKind::TimedOut.into())),
        Problem::Unconfirmed
    );
}
