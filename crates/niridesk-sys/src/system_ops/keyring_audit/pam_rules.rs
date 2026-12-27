//! Idempotent PAM stack parser/patchers and strict XDG `login.keyring` path resolution.
//!
//! - **Owns**: [`pam_text_has_keyring_rule`], [`render_greetd_pam_with_keyring`],
//!   [`render_passwd_pam_with_keyring`], [`inspect_keyring_pam_status_in`], and
//!   [`default_login_keyring_file_path`].
//! - **Does NOT own**: D-Bus probing or privileged Polkit execution (`probe_and_apply.rs`).
//! - **Safety boundaries**: Rejects NUL bytes and `> 64 KiB` PAM inputs, preserves all custom user
//!   rules, and resolves XDG data directory via `fs_safe::resolve_xdg_dir_strict`.

use std::path::{Path, PathBuf};

use super::super::SystemOpsError;
use super::types::{KeyringPamStatus, MAX_PAM_FILE_BYTES};

/// Check whether `pam_text` contains an uncommented rule of `rule_type` (`auth`, `session`,
/// `password`) referencing `pam_gnome_keyring.so` (and optionally `auto_start`).
pub fn pam_text_has_keyring_rule(
    pam_text: &str,
    rule_type: &str,
    require_auto_start: bool,
) -> bool {
    for raw in pam_text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let kind = tokens[0].strip_prefix('-').unwrap_or(tokens[0]);
        if kind != rule_type {
            continue;
        }
        let has_module = tokens[1..]
            .iter()
            .any(|tok| *tok == "pam_gnome_keyring.so" || tok.ends_with("/pam_gnome_keyring.so"));
        if !has_module {
            continue;
        }
        if !require_auto_start || tokens[1..].contains(&"auto_start") {
            return true;
        }
    }
    false
}

/// Preserve every existing line in `/etc/pam.d/greetd`, inserting only missing
/// `pam_gnome_keyring.so` `auth` and `session ... auto_start` lines immediately after
/// `system-local-login` (or after the final rule of that type). Strictly idempotent.
pub fn render_greetd_pam_with_keyring(existing: &str) -> Result<String, SystemOpsError> {
    if existing.contains('\0') {
        return Err(SystemOpsError::Validation(
            "PAM config contains NUL bytes".to_string(),
        ));
    }
    if existing.len() > MAX_PAM_FILE_BYTES {
        return Err(SystemOpsError::Validation(
            "PAM config exceeds 64 KiB safety limit".to_string(),
        ));
    }

    let mut need_auth = !pam_text_has_keyring_rule(existing, "auth", false);
    let mut need_session = !pam_text_has_keyring_rule(existing, "session", true);
    if !need_auth && !need_session {
        return Ok(existing.to_string());
    }

    let lines: Vec<&str> = existing.lines().collect();
    let mut last_auth: Option<usize> = None;
    let mut anchor_auth: Option<usize> = None;
    let mut last_session: Option<usize> = None;
    let mut anchor_session: Option<usize> = None;

    for (idx, raw) in lines.iter().enumerate() {
        let clean = raw.split('#').next().unwrap_or("").trim();
        let mut parts = clean.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        let kind = first.strip_prefix('-').unwrap_or(first);
        if kind == "auth" {
            last_auth = Some(idx);
            if clean.contains("system-local-login") {
                anchor_auth = Some(idx);
            }
        } else if kind == "session" {
            last_session = Some(idx);
            if clean.contains("system-local-login") {
                anchor_session = Some(idx);
            }
        }
    }

    let ins_auth = anchor_auth.or(last_auth);
    let ins_session = anchor_session.or(last_session);

    let mut out = String::with_capacity(existing.len() + 128);
    for (idx, raw) in lines.iter().enumerate() {
        out.push_str(raw);
        out.push('\n');
        if need_auth && ins_auth == Some(idx) {
            out.push_str("auth       optional     pam_gnome_keyring.so\n");
            need_auth = false;
        }
        if need_session && ins_session == Some(idx) {
            out.push_str("session    optional     pam_gnome_keyring.so auto_start\n");
            need_session = false;
        }
    }
    if need_auth {
        out.push_str("auth       optional     pam_gnome_keyring.so\n");
    }
    if need_session {
        out.push_str("session    optional     pam_gnome_keyring.so auto_start\n");
    }

    Ok(out)
}

/// Preserve every existing line in `/etc/pam.d/passwd`, inserting
/// `password\toptional\tpam_gnome_keyring.so` after `system-auth` (or the final `password` line)
/// when missing. Strictly idempotent.
pub fn render_passwd_pam_with_keyring(existing: &str) -> Result<String, SystemOpsError> {
    if existing.contains('\0') {
        return Err(SystemOpsError::Validation(
            "PAM config contains NUL bytes".to_string(),
        ));
    }
    if existing.len() > MAX_PAM_FILE_BYTES {
        return Err(SystemOpsError::Validation(
            "PAM config exceeds 64 KiB safety limit".to_string(),
        ));
    }
    if pam_text_has_keyring_rule(existing, "password", false) {
        return Ok(existing.to_string());
    }

    let lines: Vec<&str> = existing.lines().collect();
    let mut last_pw: Option<usize> = None;
    let mut anchor_pw: Option<usize> = None;

    for (idx, raw) in lines.iter().enumerate() {
        let clean = raw.split('#').next().unwrap_or("").trim();
        let mut parts = clean.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if parts.next().is_none() {
            continue;
        }
        if first.strip_prefix('-').unwrap_or(first) == "password" {
            last_pw = Some(idx);
            if clean.contains("system-auth") {
                anchor_pw = Some(idx);
            }
        }
    }

    let ins_pw = anchor_pw.or(last_pw);
    let mut out = String::with_capacity(existing.len() + 64);
    let mut inserted = false;
    for (idx, raw) in lines.iter().enumerate() {
        out.push_str(raw);
        out.push('\n');
        if !inserted && ins_pw == Some(idx) {
            out.push_str("password\toptional\tpam_gnome_keyring.so\n");
            inserted = true;
        }
    }
    if !inserted {
        out.push_str("password\toptional\tpam_gnome_keyring.so\n");
    }

    Ok(out)
}

/// Inspect PAM directory and module file at arbitrary roots (enables isolated temp-dir unit tests).
pub fn inspect_keyring_pam_status_in(pam_dir: &Path, pam_module_path: &Path) -> KeyringPamStatus {
    let pam_module_installed = pam_module_path.is_file();
    let greetd_path = pam_dir.join("greetd");
    let greeter_path = pam_dir.join("greetd-greeter");
    let passwd_path = pam_dir.join("passwd");

    let greetd_text =
        crate::fs_safe::read_string_bounded_strict(&greetd_path, 256 * 1024, false).ok();
    let passwd_text =
        crate::fs_safe::read_string_bounded_strict(&passwd_path, 256 * 1024, false).ok();

    KeyringPamStatus {
        pam_module_installed,
        greetd_pam_present: greetd_path.is_file(),
        greetd_auth_configured: greetd_text
            .as_deref()
            .is_some_and(|t| pam_text_has_keyring_rule(t, "auth", false)),
        greetd_session_configured: greetd_text
            .as_deref()
            .is_some_and(|t| pam_text_has_keyring_rule(t, "session", true)),
        greeter_pam_isolated: greeter_path.is_file(),
        passwd_pam_present: passwd_path.is_file(),
        passwd_sync_configured: passwd_text
            .as_deref()
            .is_some_and(|t| pam_text_has_keyring_rule(t, "password", false)),
    }
}

/// Resolve `$XDG_DATA_HOME/keyrings/login.keyring` strictly via `fs_safe::resolve_xdg_dir_strict`.
pub fn default_login_keyring_file_path() -> Option<PathBuf> {
    crate::fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
        .ok()
        .map(|d| d.join("keyrings/login.keyring"))
}
