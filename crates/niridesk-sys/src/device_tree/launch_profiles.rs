//! Unified Per-App Launch Profiles Store (`device_tree::launch_profiles`).
//!
//! - **What this file owns**: Validating and atomically persisting per-application `gamemode`,
//!   `mangohud`, `force_wayland`, and `custom_env` recipes inside
//!   `$XDG_STATE_HOME/niridesk/app_launch_profiles.json` (`0o600`).
//! - **Safety boundaries**: Enforces `^[A-Z_][A-Z0-9_]*$` naming, rejects `LD_*`, `PATH`,
//!   `BASH_ENV`, `SHELLOPTS`, `BASHOPTS`, `PS4`, and other hijackable variables, forbids ASCII
//!   control characters, caps JSON reads at `2 MiB`, rejects symlinks on both read and write,
//!   and strips invalid hand-edited entries on load without affecting sibling apps.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

use super::sanitize_hw::is_bidi_or_format_char;
use super::{
    APP_LAUNCH_PROFILES_FILENAME, MAX_CUSTOM_ENV_NAME_BYTES, MAX_CUSTOM_ENV_VALUE_BYTES,
    MAX_PROFILE_JSON_BYTES,
};

/// Per-application launch recipe persisted in `$XDG_STATE_HOME/niridesk/app_launch_profiles.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppLaunchProfile {
    #[serde(default)]
    pub gamemode: bool,
    #[serde(default)]
    pub mangohud: bool,
    #[serde(default)]
    pub force_wayland: bool,
    #[serde(default)]
    pub custom_env: BTreeMap<String, String>,
}

impl AppLaunchProfile {
    /// Returns `true` when every launch toggle is disabled and no custom environment variables are set.
    pub fn is_default(&self) -> bool {
        !self.gamemode && !self.mangohud && !self.force_wayland && self.custom_env.is_empty()
    }
}

const FORBIDDEN_CUSTOM_ENV_VARS: &[&str] = &[
    "LD_PRELOAD",
    "LD_AUDIT",
    "LD_LIBRARY_PATH",
    "LD_CONFIG",
    "LD_PROFILE",
    "LD_DYNAMIC_WEAK",
    "LD_DEBUG",
    "LD_ORIGIN_PATH",
    "LD_ASSUME_KERNEL",
    "GCONV_PATH",
    "GETCONF_DIR",
    "HOSTALIASES",
    "LOCALDOMAIN",
    "RES_OPTIONS",
    "IFS",
    "ENV",
    "BASH_ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "PS4",
    "CDPATH",
    "GLOBIGNORE",
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "WAYLAND_DISPLAY",
    "NIRI_SOCKET",
];

/// Validate a custom environment variable name (`^[A-Z_][A-Z0-9_]*$`), rejecting dangerous
/// dynamic-linker or shell execution hijacks (`LD_PRELOAD`, `LD_*`, `BASH_ENV`, `PATH`, etc.).
pub fn validate_env_var_name(name: &str) -> Result<(), SystemOpsError> {
    if name.is_empty() || name.len() > MAX_CUSTOM_ENV_NAME_BYTES {
        return Err(SystemOpsError::Validation(
            "environment variable name must be 1..=128 ASCII characters".into(),
        ));
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_') {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{name}' must start with A-Z or '_'"
        )));
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
    {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{name}' may only contain A-Z, 0-9, and '_'"
        )));
    }
    if name.starts_with("LD_") || FORBIDDEN_CUSTOM_ENV_VARS.contains(&name) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing protected or dynamic-linker environment variable '{name}'"
        )));
    }
    Ok(())
}

/// Validate a custom environment variable value (forbids ASCII control characters and excessive
/// length).
pub fn validate_env_var_value(value: &str) -> Result<(), SystemOpsError> {
    if value.len() > MAX_CUSTOM_ENV_VALUE_BYTES {
        return Err(SystemOpsError::Validation(
            "environment variable value exceeds 4096 bytes".into(),
        ));
    }
    if value.chars().any(|c| c.is_ascii_control()) {
        return Err(SystemOpsError::Validation(
            "environment variable value must not contain ASCII control characters".into(),
        ));
    }
    Ok(())
}

/// Validate every `custom_env` entry inside an [`AppLaunchProfile`].
pub fn validate_app_launch_profile(profile: &AppLaunchProfile) -> Result<(), SystemOpsError> {
    for (k, v) in &profile.custom_env {
        validate_env_var_name(k)?;
        validate_env_var_value(v)?;
    }
    Ok(())
}

fn sanitize_loaded_profile(mut profile: AppLaunchProfile) -> AppLaunchProfile {
    profile
        .custom_env
        .retain(|k, v| validate_env_var_name(k).is_ok() && validate_env_var_value(v).is_ok());
    profile
}

/// Load all per-application launch profiles from `<state_dir>/app_launch_profiles.json`.
/// Rejects symlinks (matching [`set_app_launch_profile`]); invalid `custom_env` entries or
/// unreadable files degrade gracefully without affecting launches.
pub fn load_app_launch_profiles(state_dir: &Path) -> BTreeMap<String, AppLaunchProfile> {
    let path = state_dir.join(APP_LAUNCH_PROFILES_FILENAME);
    let Ok(bytes) =
        crate::fs_safe::read_bytes_bounded_strict(&path, MAX_PROFILE_JSON_BYTES as usize, true)
    else {
        return BTreeMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<BTreeMap<String, AppLaunchProfile>>(&bytes) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (desktop_id, prof) in raw {
        let clean = sanitize_loaded_profile(prof);
        let id_safe = !desktop_id.trim().is_empty()
            && !desktop_id.contains('/')
            && !desktop_id
                .chars()
                .any(|c| c.is_control() || is_bidi_or_format_char(c));
        if !clean.is_default() && id_safe {
            out.insert(desktop_id, clean);
        }
    }
    out
}

/// Persist or remove (when `profile.is_default()`) a validated per-application launch profile
/// in `<state_dir>/app_launch_profiles.json` atomically (`0o600`).
pub fn set_app_launch_profile(
    state_dir: &Path,
    desktop_id: &str,
    profile: &AppLaunchProfile,
) -> Result<(), SystemOpsError> {
    let trimmed_id = desktop_id.trim();
    if trimmed_id.is_empty()
        || trimmed_id.len() > 256
        || trimmed_id.contains('/')
        || trimmed_id
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
    {
        return Err(SystemOpsError::Validation(
            "invalid desktop_id for app launch profile".into(),
        ));
    }
    validate_app_launch_profile(profile)?;

    let mut current = load_app_launch_profiles(state_dir);
    if profile.is_default() {
        current.remove(trimmed_id);
    } else {
        current.insert(trimmed_id.to_string(), profile.clone());
    }

    let mut bytes = serde_json::to_vec_pretty(&current)?;
    bytes.push(b'\n');
    crate::fs_safe::atomic_write_bytes_strict(
        &state_dir.join(APP_LAUNCH_PROFILES_FILENAME),
        &bytes,
        0o600,
        true,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn rejects_symlinked_launch_profiles_on_read() -> std::io::Result<()> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "niridesk-launch-prof-sym-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;

        let profile_path = dir.join(APP_LAUNCH_PROFILES_FILENAME);
        let real_path = dir.join("real_profiles.json");
        let payload = br#"{"steam.desktop":{"gamemode":true}}"#;
        crate::fs_safe::atomic_write_bytes_strict(&profile_path, payload, 0o600, true)?;

        let regular_loaded = load_app_launch_profiles(&dir);
        std::fs::rename(&profile_path, &real_path)?;
        symlink(&real_path, &profile_path)?;

        let symlink_loaded = load_app_launch_profiles(&dir);
        let write_rejected = set_app_launch_profile(
            &dir,
            "other.desktop",
            &AppLaunchProfile {
                gamemode: true,
                ..AppLaunchProfile::default()
            },
        )
        .is_err();
        let target_intact = crate::fs_safe::read_bytes_bounded_strict(
            &real_path,
            MAX_PROFILE_JSON_BYTES as usize,
            true,
        )
        .is_ok_and(|bytes| bytes.as_slice() == payload.as_slice());
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            regular_loaded.contains_key("steam.desktop"),
            "expected regular launch profiles file to load normally"
        );
        assert!(
            symlink_loaded.is_empty(),
            "expected symlinked launch profiles file to be rejected on read"
        );
        assert!(write_rejected, "expected symlinked write to be rejected");
        assert!(target_intact, "expected symlink target to stay untouched");
        Ok(())
    }
}
