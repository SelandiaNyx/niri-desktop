//! Lossless `/etc/locale.conf` and `/etc/vconsole.conf` reading, validation, rendering, and
//! backed-up Polkit installation.
//!
//! - **What this file owns**:
//!   - [`SystemLocaleConsole`] state model and bounded reads via
//!     [`read_system_locale_vconsole_in`] / [`read_system_locale_vconsole`].
//!   - Strict ASCII token validation and comment/key-preserving [`render_kv_conf_lossless`].
//!   - [`save_system_locale_vconsole_via_polkit`] backup + atomic Polkit install.
//! - **Explicitly does NOT own**: User/group enumeration (`users_groups`) or `fprintd` PAM
//!   configuration (`fprintd_pam`).
//! - **Safety invariants**: Bounds every `/etc/*` read to 256 KiB via `read_string_bounded_strict`,
//!   rejects tokens longer than 64 bytes or containing non-allowlisted bytes, and preserves unknown
//!   keys and comments verbatim.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::passkey::sanitize_label_text;
use crate::system_ops::SystemOpsError;

use super::super::polkit_install_bytes;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemLocaleConsole {
    pub lang: String,
    pub keymap: String,
    pub console_font: String,
}

fn strip_matching_quotes(s: &str) -> &str {
    if let Some(inner) = s.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        inner
    } else if let Some(inner) = s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        inner
    } else {
        s
    }
}

/// Parse a key using last-wins semantics (matching systemd/shell env files)
/// and strip one pair of matching surrounding single or double quotes.
fn parse_kv_value(raw: &str, key: &str) -> String {
    let mut result = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == key
        {
            result = sanitize_label_text(strip_matching_quotes(v.trim()), 64);
        }
    }
    result
}

/// Read `/etc/locale.conf` and `/etc/vconsole.conf` from `etc_dir`.
pub fn read_system_locale_vconsole_in(etc_dir: &Path) -> SystemLocaleConsole {
    let locale_raw =
        crate::fs_safe::read_string_bounded_strict(&etc_dir.join("locale.conf"), 256 * 1024, false)
            .unwrap_or_default();
    let vcon_raw =
        crate::fs_safe::read_string_bounded_strict(&etc_dir.join("vconsole.conf"), 256 * 1024, false)
            .unwrap_or_default();
    SystemLocaleConsole {
        lang: parse_kv_value(&locale_raw, "LANG"),
        keymap: parse_kv_value(&vcon_raw, "KEYMAP"),
        console_font: parse_kv_value(&vcon_raw, "FONT"),
    }
}

/// Read live system `/etc/locale.conf` and `/etc/vconsole.conf`.
pub fn read_system_locale_vconsole() -> SystemLocaleConsole {
    read_system_locale_vconsole_in(Path::new("/etc"))
}

fn validate_kv_key(key: &str) -> Result<(), SystemOpsError> {
    let bytes = key.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 32
        || !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_')
        || !bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid config key: {key:?}"
        )));
    }
    Ok(())
}

fn validate_kv_token(val: &str, label: &str) -> Result<(), SystemOpsError> {
    if val.is_empty()
        || val.len() > 64
        || val.starts_with('-')
        || val.contains("..")
        || !val
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label} value: {val:?}"
        )));
    }
    Ok(())
}

/// Losslessly patch `KEY=VALUE` pairs while preserving comments and unknown keys.
///
/// Duplicate keys in `updates` are resolved deterministically with last-wins
/// semantics after validating every entry, preventing duplicate EOF appends.
pub fn render_kv_conf_lossless(
    existing: &str,
    updates: &[(&str, &str)],
) -> Result<String, SystemOpsError> {
    for (k, v) in updates {
        validate_kv_key(k)?;
        validate_kv_token(v, k)?;
    }
    let mut effective: Vec<(&str, &str)> = Vec::with_capacity(updates.len());
    for &(k, v) in updates {
        if let Some(entry) = effective.iter_mut().find(|(ek, _)| *ek == k) {
            entry.1 = v;
        } else {
            effective.push((k, v));
        }
    }
    let mut seen = vec![false; effective.len()];
    let mut out_lines = Vec::new();
    for line in existing.lines() {
        let trimmed = line.trim();
        let mut replaced = false;
        if !trimmed.starts_with('#')
            && let Some((k, _)) = trimmed.split_once('=')
        {
            let kt = k.trim();
            if let Some((i, (uk, uv))) = effective
                .iter()
                .enumerate()
                .find(|(_, (uk, _))| *uk == kt)
            {
                out_lines.push(format!("{uk}={uv}"));
                seen[i] = true;
                replaced = true;
            }
        }
        if !replaced {
            out_lines.push(line.to_string());
        }
    }
    for (i, (uk, uv)) in effective.iter().enumerate() {
        if !seen[i] {
            out_lines.push(format!("{uk}={uv}"));
        }
    }
    let mut res = out_lines.join("\n");
    if !res.ends_with('\n') {
        res.push('\n');
    }
    Ok(res)
}

/// Save `/etc/locale.conf` and `/etc/vconsole.conf` via backup + atomic Polkit install.
pub fn save_system_locale_vconsole_via_polkit(
    lang: &str,
    keymap: &str,
    font: &str,
) -> Result<(), SystemOpsError> {
    if !lang.trim().is_empty() {
        let path = Path::new("/etc/locale.conf");
        let existing = match crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let rendered = render_kv_conf_lossless(&existing, &[("LANG", lang.trim())])?;
        polkit_install_bytes(
            "etc-locale-conf",
            path,
            rendered.as_bytes(),
            "0644",
            "update /etc/locale.conf",
        )?;
    }
    let mut vc_updates = Vec::new();
    if !keymap.trim().is_empty() {
        vc_updates.push(("KEYMAP", keymap.trim()));
    }
    if !font.trim().is_empty() {
        vc_updates.push(("FONT", font.trim()));
    }
    if !vc_updates.is_empty() {
        let path = Path::new("/etc/vconsole.conf");
        let existing = match crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let rendered = render_kv_conf_lossless(&existing, &vc_updates)?;
        polkit_install_bytes(
            "etc-vconsole-conf",
            path,
            rendered.as_bytes(),
            "0644",
            "update /etc/vconsole.conf",
        )?;
    }
    Ok(())
}
