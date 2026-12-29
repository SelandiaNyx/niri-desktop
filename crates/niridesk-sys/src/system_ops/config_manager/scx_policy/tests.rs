//! Only private offline images. An approved-looking service cannot grant
//! the fixture permission to call the administrator or a service manager.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

const BEFORE: &str = "# manual\nSCX_SCHEDULER=scx_cosmos\n";
const SERVICE: &str = "[Unit]\nDescription=service\n[Service]\nType=simple\nEnvironmentFile=/etc/default/scx\nExecStart=/bin/bash -c 'exec ${SCX_SCHEDULER_OVERRIDE:-$SCX_SCHEDULER} ${SCX_FLAGS_OVERRIDE:-$SCX_FLAGS} '\n";

fn setup(root: &Path) -> ConfigFilesManager {
    fs::create_dir_all(root.join("etc")).unwrap();
    ConfigFilesManager::new(root.join("niri"), root.join("config"), root.join("state"))
        .with_home_dir(root.join("home"))
        .with_etc_root(root.join("etc"))
}

fn put(root: &Path, file: &str, bytes: &[u8], mode: u32) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
}

fn service(root: &Path) {
    symlink("usr/bin", root.join("bin")).unwrap();
    for name in ["bash", "scx_lavd", "scx_cosmos"] {
        let mut bytes = [0; 20];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..].copy_from_slice(&[3, 0, 62, 0]);
        put(root, &format!("usr/bin/{name}"), &bytes, 0o755);
    }
    put(root, "etc/default/scx", BEFORE.as_bytes(), 0o644);
    put(
        root,
        "usr/lib/systemd/system/scx.service",
        SERVICE.as_bytes(),
        0o644,
    );
}

#[tokio::test]
async fn typed_names_only_and_stale_reviews_fail_before_authorization() {
    let dir = create_unique_stage_dir("scx-policy").unwrap();
    let root = &dir.0;
    let files = setup(root);
    service(root);
    let view = files.review_scx_service().unwrap();
    assert_eq!(view.backend(), Backend::Service);
    assert_eq!(view.configured(), Some(Scheduler::Cosmos));
    assert_eq!(view.available(), &[Scheduler::Cosmos, Scheduler::Lavd]);
    let change = Selection::Set(Scheduler::Lavd);
    assert_eq!(view.preview(change), Ok(Some(Scheduler::Lavd)));
    assert_eq!(view.preview(Selection::Undo), Err(Problem::NoChange));
    assert_eq!(
        view.preview(Selection::Set(Scheduler::Cosmos)),
        Err(Problem::NoChange)
    );
    assert_eq!(
        view.preview(Selection::Set(Scheduler::Rusty)),
        Err(Problem::Program)
    );
    assert_eq!(
        files.apply_scx(&view, change).await.err(),
        Some(Problem::Unsafe)
    );
    let manual = "# external\nSCX_SCHEDULER=scx_cosmos\n";
    put(root, "etc/default/scx", manual.as_bytes(), 0o644);
    assert_eq!(
        files.apply_scx(&view, change).await.err(),
        Some(Problem::Changed)
    );
    assert_eq!(
        fs::read_to_string(root.join("etc/default/scx")).unwrap(),
        manual
    );
    for backend in [Backend::Service, Backend::Loader, Backend::Legacy] {
        let id = backend.target().id();
        assert!(files.open_document(id).is_err());
        assert!(files.read_config_text(id).is_err());
        assert!(!files.catalog().iter().any(|e| e.id == id));
    }
}

#[test]
fn missing_optional_components_differ_from_incompatible_and_private_files() {
    let dir = create_unique_stage_dir("scx-offline").unwrap();
    let files = setup(&dir.0);
    assert_eq!(files.review_scx_service().err(), Some(Problem::Missing));
    assert_eq!(files.review_scx_loader().err(), Some(Problem::Missing));
    for (text, issue) in [
        (BEFORE, Problem::Unit),
        (
            "# password=secret\nSCX_SCHEDULER=scx_lavd",
            Problem::Private,
        ),
        ("SCX_SCHEDULER=/custom", Problem::Format),
    ] {
        put(&dir.0, "etc/default/scx", text.as_bytes(), 0o644);
        assert_eq!(files.review_scx_service().err(), Some(issue));
    }
    put(&dir.0, "etc/default/scx", BEFORE.as_bytes(), 0o600);
    assert_eq!(files.review_scx_service().err(), Some(Problem::Unsafe));
}

#[test]
fn never_skip_a_protected_higher_priority_loader_path() {
    let dir = create_unique_stage_dir("scx-overrides").unwrap();
    let files = setup(&dir.0);
    let text = b"default_sched = \"scx_lavd\"";
    put(&dir.0, "etc/scx_loader.toml", text, 0o644);
    assert_eq!(files.review_scx_loader().err(), Some(Problem::Unit));
    put(&dir.0, "etc/scx_loader/config.toml", text, 0o644);
    assert_eq!(
        files.review_scx_loader().err(),
        Some(Problem::MultipleFiles)
    );
    put(&dir.0, "etc/scx_loader/config.toml", b"custom = 7", 0o644);
    assert_eq!(files.review_scx_loader().err(), Some(Problem::Format));
    fs::remove_file(dir.0.join("etc/scx_loader/config.toml")).unwrap();
    symlink("missing", dir.0.join("etc/scx_loader/config.toml")).unwrap();
    assert_eq!(files.review_scx_loader().err(), Some(Problem::Unsafe));
}
