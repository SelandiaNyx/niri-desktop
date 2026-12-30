//! Actual pixbuf and local Unix listeners, never a session daemon.
//! All deliberate replacements below live in random private directories.

use super::*;
use std::fs;
use std::os::unix::{
    fs::MetadataExt,
    net::{UnixListener, UnixStream},
};

#[test]
fn real_png_decode_with_extension_and_magic_fallback_leaves_no_files() {
    let workspace = prepare().unwrap();
    png(&workspace, Path::new("no-extension")).unwrap();
    assert!(fs::read_dir(workspace.path()).unwrap().next().is_none());
    let root = workspace.path().to_owned();
    drop(workspace);
    assert!(!root.exists());
}

#[test]
fn sealed_png_replacement_survives_both_cleanup_owners() {
    let workspace = SocketWorkspace::for_listener().unwrap();
    let root = workspace.path().to_owned();
    let name = Path::new("probe.png");
    let stage = image_stage(&workspace, name).unwrap();
    let directory = stage.path().to_owned();
    let file = directory.join(name);
    let previous = directory.join("previous");
    fs::rename(&file, &previous).unwrap();
    fs::write(&file, b"replacement").unwrap();
    assert!(stage.verify().is_err());
    drop(stage);
    drop(workspace);
    assert_eq!(fs::read(&file).unwrap(), b"replacement");
    assert_eq!(fs::read(&previous).unwrap(), build_test_png_2x2());
    fs::remove_file(file).unwrap();
    fs::remove_file(previous).unwrap();
    fs::remove_dir(directory).unwrap();
    fs::remove_dir(root).unwrap();
}

#[tokio::test]
async fn stale_endpoint_in_diagnostic_directory_is_never_recovered() {
    let workspace = SocketWorkspace::for_listener().unwrap();
    let path = workspace.join(SOCKET);
    let listener = UnixListener::bind(&path).unwrap();
    let inode = fs::symlink_metadata(&path).unwrap().ino();
    drop(listener);
    assert!(HeadlessDaemonHarness::start(path.clone()).await.is_err());
    assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), inode);
    fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn later_file_or_listener_survives_server_and_workspace_shutdown() {
    for live in [false, true] {
        let workspace = SocketWorkspace::for_listener().unwrap();
        let root = workspace.path().to_owned();
        let path = workspace.join(SOCKET);
        let harness = HeadlessDaemonHarness::start(path.clone()).await.unwrap();
        fs::remove_file(&path).unwrap();
        let replacement = if live {
            Some(UnixListener::bind(&path).unwrap())
        } else {
            fs::write(&path, b"new occupant").unwrap();
            None
        };
        let inode = fs::symlink_metadata(&path).unwrap().ino();
        harness.stop().await;
        drop(workspace);
        assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), inode);
        if replacement.is_some() {
            UnixStream::connect(&path).unwrap();
        } else {
            assert_eq!(fs::read(&path).unwrap(), b"new occupant");
        }
        drop(replacement);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}

#[tokio::test]
async fn failed_exchange_stops_the_old_listener_and_preserves_the_new_directory() {
    let workspace = SocketWorkspace::for_listener().unwrap();
    let root = workspace.path().to_owned();
    let other = SocketWorkspace::new().unwrap();
    let moved = other.join("moved");
    let harness = HeadlessDaemonHarness::start(workspace.join(SOCKET))
        .await
        .unwrap();
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    let path = root.join(SOCKET);
    fs::write(&path, b"replacement").unwrap();
    assert!(exchange(&workspace, &harness).await.is_err());
    harness.stop().await;
    drop(workspace);
    assert!(!moved.join(SOCKET).exists());
    assert_eq!(fs::read(&path).unwrap(), b"replacement");
    fs::remove_file(path).unwrap();
    fs::remove_dir(root).unwrap();
}

#[tokio::test]
async fn complete_exchange_retires_directory_after_server_shutdown() {
    let workspace = SocketWorkspace::for_listener().unwrap();
    let path = workspace.path().to_owned();
    ipc(workspace).await.unwrap();
    assert!(!path.exists());
}
