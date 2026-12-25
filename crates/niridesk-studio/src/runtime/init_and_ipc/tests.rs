//! Unit tests for `runtime::init_and_ipc` submodules.
//!
//! - **Owns**: Hermetic tests for [`evaluate_eco_targets`] and
//!   [`build_studio_tokio_runtime`] using isolated temp directories.
//! - **Does NOT own**: Full `StudioRuntime::initialize_fast` integration tests
//!   (kept in `runtime::tests`).
//! - **Safety**: Zero process-wide environment mutations (`std::env::set_var`)
//!   and zero `unsafe` blocks (Rust 2024 safe).

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::ThemeTargetPaths;

use super::EcoSyncState;
use super::eco_targets::evaluate_eco_targets;
use super::fast_init::build_studio_tokio_runtime;

fn make_sandbox(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "niridesk-studio-init-ipc-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

#[test]
fn evaluate_eco_targets_reports_write_error_for_all_nine_targets() {
    let sandbox = make_sandbox("err");
    let targets = ThemeTargetPaths::under_roots(sandbox.join("cfg"), sandbox.join("data"));
    let report = evaluate_eco_targets(&targets, Some("disk full"));
    assert_eq!(report.len(), 9);
    let names: Vec<&str> = report.iter().map(|(n, _)| *n).collect();
    assert_eq!(
        names,
        vec![
            "Niri",
            "GTK3/GTK4",
            "Qt6/KDE",
            "Alacritty",
            "Fcitx5",
            "btop",
            "cava",
            "mpv",
            "Fish",
        ]
    );
    for (_, state) in report {
        match state {
            EcoSyncState::Failed(msg) => assert!(msg.contains("disk full")),
            other => panic!("expected Failed state, got {other:?}"),
        }
    }
}

#[test]
fn evaluate_eco_targets_tracks_gtk_file_presence() {
    let sandbox = make_sandbox("gtk");
    let targets = ThemeTargetPaths::under_roots(sandbox.join("cfg"), sandbox.join("data"));

    let before = evaluate_eco_targets(&targets, None);
    let gtk_before = before.iter().find(|(n, _)| *n == "GTK3/GTK4");
    assert!(matches!(
        gtk_before,
        Some((_, EcoSyncState::Failed(msg))) if msg.contains("missing target file")
    ));

    if let Some(parent) = targets.gtk4_css.parent() {
        assert!(fs::create_dir_all(parent).is_ok());
    }
    assert!(fs::write(&targets.gtk4_css, "/* test */\n").is_ok());

    let after = evaluate_eco_targets(&targets, None);
    let gtk_after = after.iter().find(|(n, _)| *n == "GTK3/GTK4");
    assert!(matches!(gtk_after, Some((_, EcoSyncState::Synced(_)))));

    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn build_studio_tokio_runtime_runs_async_future() {
    let rt = build_studio_tokio_runtime();
    let result = rt.block_on(async { 40_u32 + 2 });
    assert_eq!(result, 42);
}
