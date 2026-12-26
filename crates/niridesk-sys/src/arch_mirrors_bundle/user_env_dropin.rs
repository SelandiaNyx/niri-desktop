//! Isolated user-session environment drop-in (`environment.d/61-niridesk-user-env.conf`).
//!
//! Safety invariant: never touches `60-niridesk-proxy.conf`, validates POSIX keys and values,
//! and writes atomically with `0o600` permissions.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;
use super::{MAX_USER_ENV_VALUE_BYTES, MAX_USER_ENV_VARS, USER_ENV_DROPIN_REL_PATH};

// ============================================================================
// 2. Isolated User Session Environment Variables (`61-niridesk-user-env.conf`)
// ============================================================================

/// A validated user session environment variable inside `61-niridesk-user-env.conf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserEnvEntry {
    pub key: String,
    pub value: String,
}

/// Curated Wayland / Arch session environment variable hint for Studio UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserEnvPreset {
    pub key: &'static str,
    pub suggested_value: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
}

const USER_ENV_PRESETS: &[UserEnvPreset] = &[
    UserEnvPreset {
        key: "EDITOR",
        suggested_value: "nvim",
        desc_zh: "终端与工具默认文本编辑器",
        desc_en: "Default terminal text editor",
    },
    UserEnvPreset {
        key: "PROTON_ENABLE_WAYLAND",
        suggested_value: "1",
        desc_zh: "启用 Proton 原生 Wayland 驱动",
        desc_en: "Enable native Proton Wayland backend",
    },
    UserEnvPreset {
        key: "ELECTRON_OZONE_PLATFORM_HINT",
        suggested_value: "wayland",
        desc_zh: "让 Electron 应用优先走原生 Wayland",
        desc_en: "Hint Electron apps to use native Wayland",
    },
    UserEnvPreset {
        key: "SDL_VIDEODRIVER",
        suggested_value: "wayland",
        desc_zh: "SDL 游戏优先使用 Wayland 视频后端",
        desc_en: "Prefer Wayland video driver for SDL games",
    },
    UserEnvPreset {
        key: "MOZ_ENABLE_WAYLAND",
        suggested_value: "1",
        desc_zh: "Firefox 等 Mozilla 应用启用 Wayland",
        desc_en: "Enable native Wayland in Mozilla apps",
    },
    UserEnvPreset {
        key: "QT_QPA_PLATFORM",
        suggested_value: "wayland;xcb",
        desc_zh: "Qt 应用优先 Wayland 并保留兼容回退",
        desc_en: "Prefer Wayland for Qt apps with X11 fallback",
    },
];

pub fn curated_user_env_presets() -> &'static [UserEnvPreset] {
    USER_ENV_PRESETS
}

/// Resolve `$XDG_CONFIG_HOME` (honoring `$HOME/.config`, trusted `getpwuid_r`, or UID-private `0700` dir).
pub fn default_xdg_config_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "config")
}

/// Resolve `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
pub fn default_user_env_dropin_path() -> PathBuf {
    default_xdg_config_dir().join(USER_ENV_DROPIN_REL_PATH)
}

/// Validate a POSIX environment variable name strictly matching `^[A-Z_][A-Z0-9_]{0,63}$`.
pub fn validate_posix_env_key(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(SystemOpsError::Validation(
            "environment variable key must be 1..=64 characters".into(),
        ));
    }
    let bytes = trimmed.as_bytes();
    if !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_') {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{trimmed}' must start with A-Z or '_'"
        )));
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{trimmed}' must match ^[A-Z_][A-Z0-9_]{{0,63}}$"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validate an environment variable value (non-empty, `<= 2048` bytes, no control chars/newlines/NUL).
pub fn validate_env_value(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(
            "environment variable value must not be empty".into(),
        ));
    }
    if trimmed.len() > MAX_USER_ENV_VALUE_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "environment variable value exceeds {MAX_USER_ENV_VALUE_BYTES} bytes"
        )));
    }
    if raw
        .chars()
        .any(|c| c == '\0' || c.is_control() || crate::http_client::is_bidi_format_char(c))
    {
        return Err(SystemOpsError::Validation(
            "environment variable value must not contain newlines, control, or Bidi characters"
                .into(),
        ));
    }
    Ok(trimmed.to_string())
}

pub(super) fn unquote_systemd_env_value(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\'
                && let Some(next_ch) = chars.next()
            {
                out.push(next_ch);
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

fn format_systemd_env_value(val: &str) -> String {
    let needs_quotes = val
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\'' | '\\' | '$'));
    if !needs_quotes {
        return val.to_string();
    }
    let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Parse `environment.d/61-niridesk-user-env.conf` contents into validated [`UserEnvEntry`] rows.
pub fn parse_user_env_conf(raw: &str) -> Vec<UserEnvEntry> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();

    for line_raw in raw.lines() {
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let Ok(key) = validate_posix_env_key(k_raw) else {
            continue;
        };
        let unquoted = unquote_systemd_env_value(v_raw);
        let Ok(value) = validate_env_value(&unquoted) else {
            continue;
        };
        if seen.insert(key.clone()) {
            entries.push(UserEnvEntry { key, value });
        }
    }

    entries
}

/// Validate and render `environment.d/61-niridesk-user-env.conf`.
pub fn render_user_env_conf(entries: &[UserEnvEntry]) -> Result<String, SystemOpsError> {
    if entries.len() > MAX_USER_ENV_VARS {
        return Err(SystemOpsError::Validation(format!(
            "cannot store more than {MAX_USER_ENV_VARS} user session variables"
        )));
    }

    let mut clean: Vec<UserEnvEntry> = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    for entry in entries {
        let key = validate_posix_env_key(&entry.key)?;
        let value = validate_env_value(&entry.value)?;
        if !seen.insert(key.clone()) {
            return Err(SystemOpsError::Validation(format!(
                "duplicate environment variable key '{key}'"
            )));
        }
        clean.push(UserEnvEntry { key, value });
    }

    let mut out = String::from(
        "# Managed by NiriDesk Studio · Isolated User Session Environment Variables\n\
         # Completely isolated from 60-niridesk-proxy.conf.\n",
    );
    for entry in clean {
        out.push_str(&entry.key);
        out.push('=');
        out.push_str(&format_systemd_env_value(&entry.value));
        out.push('\n');
    }
    Ok(out)
}

/// Read `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf`.
pub fn load_user_env_vars() -> Result<Vec<UserEnvEntry>, SystemOpsError> {
    load_user_env_vars_at(&default_user_env_dropin_path())
}

/// Symlink-safe bounded reader for `61-niridesk-user-env.conf` at an explicit path.
pub fn load_user_env_vars_at(path: &Path) -> Result<Vec<UserEnvEntry>, SystemOpsError> {
    match crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, true) {
        Ok(raw) => Ok(parse_user_env_conf(&raw)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            let msg = e.to_string();
            if msg.contains("non-regular") {
                Err(SystemOpsError::Validation(msg))
            } else {
                Err(SystemOpsError::PermissionDenied(msg))
            }
        }
        Err(e) if e.kind() == ErrorKind::InvalidData => Err(SystemOpsError::Validation(e.to_string())),
        Err(e) => Err(SystemOpsError::Io(e)),
    }
}

/// Write `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` atomically (mode `0600`).
pub fn save_user_env_vars(entries: &[UserEnvEntry]) -> Result<(), SystemOpsError> {
    save_user_env_vars_at(&default_user_env_dropin_path(), entries)
}

/// Symlink-safe atomic `0600` writer for `61-niridesk-user-env.conf` at an explicit path.
pub fn save_user_env_vars_at(path: &Path, entries: &[UserEnvEntry]) -> Result<(), SystemOpsError> {
    if let Some(parent) = path.parent()
        && let Ok(pmeta) = fs::symlink_metadata(parent)
        && pmeta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to write inside symlinked environment.d directory: {}",
            parent.display()
        )));
    }
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to overwrite symlinked environment drop-in: {}",
            path.display()
        )));
    }

    if entries.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(SystemOpsError::Io(e)),
        }
    }

    let rendered = render_user_env_conf(entries)?;
    crate::fs_safe::atomic_write_bytes_strict(path, rendered.as_bytes(), 0o600, true)?;
    Ok(())
}

