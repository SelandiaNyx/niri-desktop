//! Unit tests for `runtime::init_and_ipc` submodules, split by domain:
//!
//! - `init_and_env`: compile-time invariants, `evaluate_eco_targets`,
//!   `EcoSyncState`, and XDG theme target resolution.
//! - `ipc_and_state`: `build_studio_tokio_runtime`,
//!   `StudioRuntime::resolve_primary_output`, and `initialize_fast` /
//!   read-only IPC invariants using isolated temp sockets.
//! - **Does NOT own**: Full async hydration integration tests (kept in
//!   `runtime::tests`).
//! - **Safety**: Zero hardcoded host paths, zero `std::env::set_var`, zero
//!   GPU/GTK display requirements, and zero `unsafe` blocks (Rust 2024 safe).

use std::env;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::ThemeTargetPaths;
use niridesk_sys::{NiriLogicalOutput, NiriOutput};

use super::{EcoSyncState, StudioInitialData};

mod init_and_env;
mod ipc_and_state;

type EcoEntry = (&'static str, EcoSyncState);
type EcoReport = Vec<EcoEntry>;
type TargetSpec = (&'static str, PathBuf);

const EXPECTED_TARGETS: [&str; 9] = [
    "Niri",
    "GTK3/GTK4",
    "Qt6/KDE",
    "Alacritty",
    "Fcitx5",
    "btop",
    "cava",
    "mpv",
    "Fish",
];

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary sandbox removed automatically on drop (even on panic).
struct SandboxDir(PathBuf);

impl SandboxDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        Self(env::temp_dir().join(format!(
            "niridesk-studio-init-ipc-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SandboxDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn target_specs(targets: &ThemeTargetPaths) -> [TargetSpec; 9] {
    [
        ("Niri", targets.niri_theme_kdl.clone()),
        ("GTK3/GTK4", targets.gtk4_css.clone()),
        ("Qt6/KDE", targets.qt6ct_conf.clone()),
        ("Alacritty", targets.alacritty_toml.clone()),
        ("Fcitx5", targets.fcitx5_theme_dir.join("theme.conf")),
        ("btop", targets.btop_theme.clone()),
        ("cava", targets.cava_theme.clone()),
        ("mpv", targets.mpv_conf.clone()),
        ("Fish", targets.fish_theme.clone()),
    ]
}

fn find_state<'a>(report: &'a EcoReport, name: &str) -> &'a EcoSyncState {
    report
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, state)| state)
        .unwrap_or_else(|| panic!("missing target entry {name:?}"))
}

fn state_payload(state: &EcoSyncState) -> &str {
    match state {
        EcoSyncState::Synced(s) | EcoSyncState::NotInstalled(s) | EcoSyncState::Failed(s) => s,
    }
}

fn write_file_with_parents(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        assert!(fs::create_dir_all(parent).is_ok());
    }
    assert!(fs::write(path, content).is_ok());
}

fn mk_output(name: &str, scale: Option<f64>) -> NiriOutput {
    NiriOutput {
        name: name.to_string(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: None,
        modes: Vec::new(),
        current_mode: None,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: scale.map(|s| NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: s,
            transform: "normal".to_string(),
        }),
    }
}

fn assert_send_static_future<F: Future<Output = StudioInitialData> + Send + 'static>(_f: &F) {}

fn assert_clone_and_send<T: Clone + Send>() {}
