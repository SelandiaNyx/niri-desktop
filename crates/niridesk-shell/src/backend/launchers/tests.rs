//! Unit tests for `backend/launchers/` covering detach survival, executable-bit discovery,
//! and strict XDG target resolution.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::studio_supervisor::{resolve_binary_in_dirs, supervise_studio_child};
use super::theme_writer::resolve_host_theme_targets;

#[tokio::test]
async fn supervisor_detach_never_kills_live_child_even_with_kill_on_drop() {
    let child = Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn sleep");
    let pid = child.id().expect("child pid");
    let pid_slot = Arc::new(AtomicU32::new(pid));
    let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
    let (kill_tx, kill_rx) = oneshot::channel();
    let task = tokio::spawn(supervise_studio_child(
        child,
        pid,
        Arc::clone(&pid_slot),
        ui_tx,
        kill_rx,
    ));

    // Simulate `StudioSupervisor::detach()` dropping `kill_tx` during shell restart.
    drop(kill_tx);
    tokio::time::sleep(Duration::from_millis(120)).await;

    // Child MUST still be alive (`kill(pid, 0) == 0`).
    // SAFETY: probe-only signal 0 checks existence of our own test child.
    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) };
    assert_eq!(alive, 0, "detach() must not SIGKILL live child pid {pid}");

    // Clean up test child so no orphan remains.
    // SAFETY: `pid` is our own live child process spawned above.
    unsafe {
        let _ = libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
}

#[test]
fn resolve_binary_in_dirs_requires_executable_bit_and_rejects_invalid_names() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "niridesk-launchers-bin-test-{}-{nanos}",
        std::process::id()
    ));
    let sibling = root.join("sibling");
    let path_bin = root.join("path");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::create_dir_all(&path_bin).unwrap();

    // Non-executable regular file in sibling dir MUST be skipped in favor of PATH executable.
    let non_exec = sibling.join("demo-tool");
    std::fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

    let exec_in_path = path_bin.join("demo-tool");
    std::fs::write(&exec_in_path, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&exec_in_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        resolve_binary_in_dirs(
            "demo-tool",
            Some(&sibling),
            Some(OsStr::new(path_bin.to_string_lossy().as_ref())),
        ),
        Some(exec_in_path)
    );
    assert_eq!(
        resolve_binary_in_dirs("demo-tool", Some(&sibling), None),
        None
    );

    for bad in ["", ".", "..", "../demo-tool", "a/b", "demo\0tool"] {
        assert_eq!(
            resolve_binary_in_dirs(
                bad,
                Some(&sibling),
                Some(OsStr::new(path_bin.to_string_lossy().as_ref())),
            ),
            None,
            "invalid binary name {bad:?} must be rejected"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_host_theme_targets_returns_absolute_paths_under_xdg_or_home() {
    let targets = resolve_host_theme_targets()
        .expect("strict XDG resolution must succeed in a valid user environment");
    assert!(targets.niri_theme_kdl.is_absolute());
    assert!(targets.alacritty_toml.is_absolute());
}
