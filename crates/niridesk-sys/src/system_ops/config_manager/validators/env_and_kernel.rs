//! Polkit staging checks, `environment.d` drop-in validators, and kernel module validators.
//!
//! - **What this file owns**: `validate_staged_polkit_file`, `validate_proxy_env_dropin_text`,
//!   `validate_user_env_dropin_text`, `validate_modules_load_text`, and
//!   `validate_modprobe_blacklist_text`.
//! - **Explicitly does NOT touch**: Disk writes, unified diffing (`diff.rs`), or TOML/JSONC/SPA
//!   parsing (`structured.rs`).
//! - **Safety invariants**: Enforces regular non-symlink `0600` owner-matched Polkit staged files,
//!   rejects NUL bytes across all drop-in/module files, and rejects unescaped interior quotes in
//!   quoted `environment.d` values.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use crate::arch_maintenance::{validate_blacklist_module_name, validate_kernel_module_name};
use crate::arch_mirrors_bundle::{validate_env_value, validate_posix_env_key};
use crate::fs_safe::effective_uid;
use crate::net_advanced::{validate_no_proxy_list, validate_proxy_url};

use super::super::SystemOpsError;

pub(crate) fn validate_staged_polkit_file(staged_path: &Path) -> Result<(), SystemOpsError> {
    let meta = fs::symlink_metadata(staged_path).map_err(SystemOpsError::Io)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must be a regular non-symlink file".into(),
        ));
    }
    if meta.uid() != effective_uid() {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must be owned by the current effective user".into(),
        ));
    }
    if (meta.permissions().mode() & 0o777) != 0o600 {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must have strict 0600 permissions".into(),
        ));
    }
    Ok(())
}

fn unquote_environment_d_value(raw: &str) -> Result<String, SystemOpsError> {
    let t = raw.trim();
    if t.starts_with('"') {
        if t.len() < 2 || !t.ends_with('"') {
            return Err(SystemOpsError::Validation(
                "unclosed double-quoted environment value".into(),
            ));
        }
        let inner = &t[1..t.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        let mut trailing_escape = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next_ch) = chars.next() {
                    out.push(next_ch);
                } else {
                    trailing_escape = true;
                }
            } else if ch == '"' {
                return Err(SystemOpsError::Validation(
                    "unescaped double quote inside double-quoted environment value".into(),
                ));
            } else {
                out.push(ch);
            }
        }
        if trailing_escape {
            return Err(SystemOpsError::Validation(
                "unclosed double-quoted environment value (trailing backslash)".into(),
            ));
        }
        return Ok(out);
    }
    if t.starts_with('\'') {
        if t.len() < 2 || !t.ends_with('\'') {
            return Err(SystemOpsError::Validation(
                "unclosed single-quoted environment value".into(),
            ));
        }
        let inner = &t[1..t.len() - 1];
        if inner.contains('\'') {
            return Err(SystemOpsError::Validation(
                "unexpected single quote inside single-quoted environment value".into(),
            ));
        }
        return Ok(inner.to_string());
    }
    if t.contains('"') || t.contains('\'') {
        return Err(SystemOpsError::Validation(
            "unexpected quote inside unquoted environment value".into(),
        ));
    }
    Ok(t.to_string())
}

/// Validate `$XDG_CONFIG_HOME/environment.d/60-niridesk-proxy.conf` syntax and proxy URLs.
pub(crate) fn validate_proxy_env_dropin_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "proxy config must not contain NUL bytes".into(),
        ));
    }
    for (idx, line_raw) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(SystemOpsError::Validation(format!(
                "expected KEY=VALUE assignment on line {line_no}"
            )));
        };
        let key = k_raw.trim();
        if key.is_empty()
            || key.len() > 64
            || !(key.as_bytes()[0].is_ascii_alphabetic() || key.as_bytes()[0] == b'_')
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid proxy environment variable '{key}' on line {line_no}"
            )));
        }
        let unquoted = unquote_environment_d_value(v_raw)?;
        if unquoted.chars().any(char::is_control) {
            return Err(SystemOpsError::Validation(format!(
                "control characters are forbidden in proxy value on line {line_no}"
            )));
        }
        match key {
            "HTTP_PROXY" | "http_proxy" | "HTTPS_PROXY" | "https_proxy" | "ALL_PROXY"
            | "all_proxy" | "FTP_PROXY" | "ftp_proxy" => {
                validate_proxy_url(&unquoted)?;
            }
            "NO_PROXY" | "no_proxy" => {
                validate_no_proxy_list(&unquoted)?;
            }
            _ => {
                if unquoted.is_empty() {
                    return Err(SystemOpsError::Validation(format!(
                        "environment variable '{key}' has empty value on line {line_no}"
                    )));
                }
                if unquoted
                    .chars()
                    .any(crate::text_sanitize::is_bidi_or_invisible_format)
                {
                    return Err(SystemOpsError::Validation(format!(
                        "invisible or Bidi override characters are forbidden in environment variable '{key}' on line {line_no}"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Validate `$XDG_CONFIG_HOME/environment.d/61-niridesk-user-env.conf` syntax and POSIX env vars.
pub(crate) fn validate_user_env_dropin_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "user environment config must not contain NUL bytes".into(),
        ));
    }
    for (idx, line_raw) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line_raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            return Err(SystemOpsError::Validation(format!(
                "expected KEY=VALUE assignment on line {line_no}"
            )));
        };
        validate_posix_env_key(k_raw)?;
        let unquoted = unquote_environment_d_value(v_raw)?;
        validate_env_value(&unquoted)?;
    }
    Ok(())
}

pub(in crate::system_ops::config_manager) fn validate_modules_load_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "modules-load configuration must not contain NUL bytes".into(),
        ));
    }
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        validate_kernel_module_name(trimmed)?;
    }
    Ok(())
}

pub(in crate::system_ops::config_manager) fn validate_modprobe_blacklist_text(raw: &str) -> Result<(), SystemOpsError> {
    if raw.contains('\0') {
        return Err(SystemOpsError::Validation(
            "modprobe.d configuration must not contain NUL bytes".into(),
        ));
    }
    for (idx, raw_line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(directive) = parts.next() else {
            continue;
        };
        match directive {
            "blacklist" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after 'blacklist' on line {line_no}"
                    )));
                };
                if parts.next().is_some() {
                    return Err(SystemOpsError::Validation(format!(
                        "unexpected extra token after 'blacklist {mod_name}' on line {line_no}"
                    )));
                }
                validate_blacklist_module_name(mod_name)?;
            }
            "install" | "remove" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after '{directive}' on line {line_no}"
                    )));
                };
                if parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing command after '{directive} {mod_name}' on line {line_no}"
                    )));
                }
                validate_blacklist_module_name(mod_name)?;
            }
            "options" => {
                let Some(mod_name) = parts.next() else {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module name after 'options' on line {line_no}"
                    )));
                };
                if parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing module option after 'options {mod_name}' on line {line_no}"
                    )));
                }
                validate_kernel_module_name(mod_name)?;
            }
            "alias" | "softdep" | "weakdep" => {
                if parts.next().is_none() || parts.next().is_none() {
                    return Err(SystemOpsError::Validation(format!(
                        "incomplete '{directive}' directive on line {line_no}"
                    )));
                }
            }
            _ => {
                return Err(SystemOpsError::Validation(format!(
                    "unsupported modprobe.d directive '{directive}' on line {line_no}"
                )));
            }
        }
    }
    Ok(())
}
