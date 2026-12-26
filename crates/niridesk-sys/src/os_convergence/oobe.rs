//! First-run OOBE (Out-of-Box Experience) state persistence and eligibility gate
//! (`$XDG_STATE_HOME/niridesk/oobe.json`).
//!
//! - **What this file owns**:
//!   - `OobeState` schema v1, `OobeEligibility`, `EXISTING_USER_MARKERS`, and symlink-safe
//!     `load_oobe_state` / `save_oobe_state` / `detect_oobe_eligibility_in` /
//!     `mark_oobe_completed_in` / `mark_oobe_skipped_in` helpers.
//!   - Fail-closed detection ensuring already-configured users (existing `appearance.json`,
//!     `language.json`, `wallpaper.json`, etc.) or malformed/symlink `oobe.json` are never
//!     interrupted by the welcome wizard on upgrade.
//! - **Does NOT own**: GTK4 wizard rendering (`niridesk-studio`) or daemon launch orchestration
//!   (`niridesk-shell`).
//! - **Safety & fault-isolation invariants**:
//!   - Strictly excludes `shell.db` and `bootstrap-profile.json` from `EXISTING_USER_MARKERS`
//!     because those are created on a brand-new user's very first boot.
//!   - All writes go through `crate::fs_safe::{ensure_owned_private_dir, atomic_write_bytes_strict}`
//!     with `0o600` mode, `O_NOFOLLOW`, and `sync_all`.
//!   - Bounded read size (`16 KiB`) and zero `.unwrap()`/`.expect()` on fallible I/O.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fs_safe;
use crate::system_ops::SystemOpsError;

/// Current JSON schema version for `oobe.json`.
pub const OOBE_SCHEMA_VERSION: u32 = 1;

/// Filename stored under `$XDG_STATE_HOME/niridesk/`.
pub const OOBE_STATE_FILENAME: &str = "oobe.json";

/// Maximum accepted size when reading `oobe.json`.
const MAX_OOBE_FILE_BYTES: u64 = 16 * 1024;

/// State files whose presence proves the user already configured NiriDesk prior to OOBE.
///
/// Intentionally omits `shell.db` and `bootstrap-profile.json`, which are created automatically
/// during `bootstrap.sh` and first `niridesk-shell` startup.
pub const EXISTING_USER_MARKERS: [&str; 8] = [
    "appearance.json",
    "language.json",
    "wallpaper.json",
    "desktop-settings.json",
    "performance.json",
    "rail-layout.json",
    "accessibility.json",
    "night-light.json",
];

/// Persisted completion/skip record for the NiriDesk first-run welcome wizard.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OobeState {
    pub schema_version: u32,
    pub completed: bool,
    pub skipped: bool,
    pub updated_at_unix: u64,
    pub app_version: String,
}

impl OobeState {
    fn new(completed: bool, skipped: bool) -> Self {
        let updated_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            schema_version: OOBE_SCHEMA_VERSION,
            completed,
            skipped,
            updated_at_unix,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Result of checking whether the first-run welcome wizard should auto-present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OobeEligibility {
    FreshFirstRun,
    AlreadyCompleted,
    AlreadySkipped,
    ExistingConfiguredUser,
    SuppressedByEnv,
}

impl OobeEligibility {
    /// Returns `true` only on a genuinely fresh, unsuppressed first run.
    pub const fn should_auto_present(self) -> bool {
        matches!(self, Self::FreshFirstRun)
    }
}

/// Resolve the full path to `oobe.json` inside `state_dir`.
pub fn oobe_state_path(state_dir: &Path) -> PathBuf {
    state_dir.join(OOBE_STATE_FILENAME)
}

/// Safely load `oobe.json` from `state_dir`.
///
/// Returns `None` if the file is absent, is a symlink, is not a regular file, exceeds `16 KiB`,
/// or contains invalid JSON.
pub fn load_oobe_state(state_dir: &Path) -> Option<OobeState> {
    let path = oobe_state_path(state_dir);
    let buf = fs_safe::read_bytes_bounded_strict(&path, MAX_OOBE_FILE_BYTES as usize, true).ok()?;
    let mut state = serde_json::from_slice::<OobeState>(&buf).ok()?;
    state.app_version = crate::passkey::sanitize_label_text(&state.app_version, 64);
    Some(state)
}

/// Atomically persist `state` to `state_dir/oobe.json` with `0o600` permissions and `O_NOFOLLOW`.
pub fn save_oobe_state(state_dir: &Path, state: &OobeState) -> Result<(), SystemOpsError> {
    fs_safe::ensure_owned_private_dir(state_dir)?;
    let path = oobe_state_path(state_dir);
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| SystemOpsError::CommandFailed(format!("serialize oobe.json: {e}")))?;
    fs_safe::atomic_write_bytes_strict(&path, &bytes, 0o600, true)?;
    Ok(())
}

/// Determine OOBE auto-present eligibility for `state_dir` without touching live env vars.
pub fn detect_oobe_eligibility_in(state_dir: &Path, skip_env: bool) -> OobeEligibility {
    if skip_env {
        return OobeEligibility::SuppressedByEnv;
    }

    if let Some(state) = load_oobe_state(state_dir) {
        if state.completed {
            return OobeEligibility::AlreadyCompleted;
        }
        if state.skipped {
            return OobeEligibility::AlreadySkipped;
        }
    }

    // Fail-closed: if `oobe.json` exists as a symlink or malformed/unreadable entry, never nag.
    let path = oobe_state_path(state_dir);
    if fs::symlink_metadata(&path).is_ok() {
        return OobeEligibility::AlreadySkipped;
    }

    // Existing user migration guard: if any core user preference file exists, stay out of the way.
    for marker in EXISTING_USER_MARKERS {
        let marker_path = state_dir.join(marker);
        if let Ok(meta) = fs::symlink_metadata(&marker_path)
            && !meta.file_type().is_symlink()
            && meta.is_file()
        {
            return OobeEligibility::ExistingConfiguredUser;
        }
    }

    OobeEligibility::FreshFirstRun
}

fn env_flag_truthy(name: &str) -> bool {
    env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn oobe_suppressed_by_env() -> bool {
    env_flag_truthy("NIRIDESK_SKIP_OOBE") || env_flag_truthy("NIRIDESK_PRIVATE_PROBE")
}

/// Determine OOBE auto-present eligibility for the current user's NiriDesk state directory.
pub fn detect_oobe_eligibility() -> OobeEligibility {
    detect_oobe_eligibility_in(&crate::state_root_dir(), oobe_suppressed_by_env())
}

/// Convenience predicate returning `true` iff the welcome wizard should auto-present now.
pub fn should_auto_present_oobe() -> bool {
    detect_oobe_eligibility().should_auto_present()
}

/// Record OOBE as completed inside `state_dir`.
pub fn mark_oobe_completed_in(state_dir: &Path) -> Result<OobeState, SystemOpsError> {
    let state = OobeState::new(true, false);
    save_oobe_state(state_dir, &state)?;
    Ok(state)
}

/// Record OOBE as skipped inside `state_dir`.
pub fn mark_oobe_skipped_in(state_dir: &Path) -> Result<OobeState, SystemOpsError> {
    let state = OobeState::new(false, true);
    save_oobe_state(state_dir, &state)?;
    Ok(state)
}

/// Record OOBE as completed in the default NiriDesk state directory.
pub fn mark_oobe_completed() -> Result<OobeState, SystemOpsError> {
    mark_oobe_completed_in(&crate::state_root_dir())
}

/// Record OOBE as skipped in the default NiriDesk state directory.
pub fn mark_oobe_skipped() -> Result<OobeState, SystemOpsError> {
    mark_oobe_skipped_in(&crate::state_root_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "niridesk-oobe-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test dir");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fresh_dir_and_bootstrap_only_artifacts_trigger_first_run() {
        let dir = TestDir::new("fresh");
        assert_eq!(
            detect_oobe_eligibility_in(dir.path(), false),
            OobeEligibility::FreshFirstRun
        );
        assert!(OobeEligibility::FreshFirstRun.should_auto_present());

        fs::write(dir.path().join("shell.db"), b"sqlite").expect("write shell.db");
        fs::write(dir.path().join("bootstrap-profile.json"), b"{}").expect("write profile");
        assert_eq!(
            detect_oobe_eligibility_in(dir.path(), false),
            OobeEligibility::FreshFirstRun
        );
    }

    #[test]
    fn existing_user_markers_suppress_oobe() {
        for marker in ["appearance.json", "language.json", "wallpaper.json"] {
            let dir = TestDir::new(marker);
            fs::write(dir.path().join(marker), b"{}").expect("write marker");
            let elig = detect_oobe_eligibility_in(dir.path(), false);
            assert_eq!(
                elig,
                OobeEligibility::ExistingConfiguredUser,
                "marker={marker}"
            );
            assert!(!elig.should_auto_present());
        }
    }

    #[test]
    fn completed_and_skipped_states_persist_mode_0600() {
        let dir_done = TestDir::new("done");
        let done = mark_oobe_completed_in(dir_done.path()).expect("mark completed");
        assert!(done.completed && !done.skipped);
        assert_eq!(done.schema_version, OOBE_SCHEMA_VERSION);
        let mode = fs::metadata(oobe_state_path(dir_done.path()))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            detect_oobe_eligibility_in(dir_done.path(), false),
            OobeEligibility::AlreadyCompleted
        );

        let dir_skip = TestDir::new("skip");
        let skipped = mark_oobe_skipped_in(dir_skip.path()).expect("mark skipped");
        assert!(!skipped.completed && skipped.skipped);
        assert_eq!(
            detect_oobe_eligibility_in(dir_skip.path(), false),
            OobeEligibility::AlreadySkipped
        );
    }

    #[test]
    fn env_suppression_and_symlink_fail_closed() {
        let dir = TestDir::new("env");
        assert_eq!(
            detect_oobe_eligibility_in(dir.path(), true),
            OobeEligibility::SuppressedByEnv
        );
        assert!(!OobeEligibility::SuppressedByEnv.should_auto_present());

        let target = dir.path().join("target.json");
        fs::write(&target, br#"{"schema_version":1,"completed":false,"skipped":false,"updated_at_unix":0,"app_version":"0.2.0"}"#).expect("write target");
        std::os::unix::fs::symlink(&target, oobe_state_path(dir.path())).expect("symlink");
        assert_eq!(load_oobe_state(dir.path()), None);
        assert_eq!(
            detect_oobe_eligibility_in(dir.path(), false),
            OobeEligibility::AlreadySkipped
        );
    }

    #[test]
    fn load_oobe_state_sanitizes_bidi_and_caps_app_version() {
        let dir = TestDir::new("bidi");
        let raw = format!(
            r#"{{"schema_version":1,"completed":true,"skipped":false,"updated_at_unix":1,"app_version":"\u202E0.2.0\t\u061C{}"}}"#,
            "9".repeat(120)
        );
        fs::write(oobe_state_path(dir.path()), raw).expect("write raw");
        let loaded = load_oobe_state(dir.path()).expect("load state");
        assert!(!crate::passkey::has_control_or_bidi(&loaded.app_version));
        assert!(loaded.app_version.starts_with("0.2.0 "));
        assert_eq!(loaded.app_version.chars().count(), 64);
    }
}
