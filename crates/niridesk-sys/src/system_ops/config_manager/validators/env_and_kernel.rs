//! Legacy staging guards for other subsystems and private environment
//! validators. Module policy now lives in niridesk-config and is run on
//! both sides of the authorization boundary.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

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
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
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
