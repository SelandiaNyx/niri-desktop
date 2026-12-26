//! Read-only kernel THP mode parser/reader, session `environment.d` drop-in inspector, and
//! Intel Xe PSR guard probe.
//!
//! - **What this file owns**: `parse_transparent_hugepage_mode`,
//!   `read_transparent_hugepage_mode_from`, `read_transparent_hugepage_mode`,
//!   `SessionEnvAudit`, `inspect_session_env_dropins`, and `has_active_xe_psr_guard`.
//! - **Safety & degradation boundary**: Strictly read-only bounded reads. THP follows kernel
//!   `/sys/*` symlinks without `O_NOFOLLOW`; `environment.d` drop-ins reject symlinked parent
//!   directories and symlinked drop-in files via `O_NOFOLLOW`.

use std::fs;
use std::path::Path;

use super::MAX_AUDIT_CONFIG_BYTES;
use crate::arch_mirrors_bundle::USER_ENV_DROPIN_REL_PATH;
use crate::net_advanced::PROXY_DROPIN_REL_PATH;
use crate::system_ops::SystemOpsError;
use crate::system_ops::config_manager::{
    validate_proxy_env_dropin_text, validate_user_env_dropin_text,
};

pub(super) const MAX_THP_READ_BYTES: usize = 4 * 1024;
const MAX_PROC_CMDLINE_BYTES: usize = 64 * 1024;
const MAX_MODPROBE_SCAN_ENTRIES: usize = 256;
const MAX_MODPROBE_LINES_PER_FILE: usize = 4096;

/// Parse `/sys/kernel/mm/transparent_hugepage/enabled` (e.g. `always [madvise] never`)
/// into a canonical active mode token.
pub(in crate::system_ops::health_audit) fn parse_transparent_hugepage_mode(raw: &str) -> &'static str {
    for token in raw.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return match active {
                "always" => "always",
                "madvise" => "madvise",
                "never" => "never",
                _ => "unknown",
            };
        }
    }
    "unavailable"
}

/// Read THP mode from `path` using bounded (`<= 4 KiB`) `O_NONBLOCK` I/O without `O_NOFOLLOW`
/// so kernel `/sys/*` symlinks resolve cleanly while rejecting oversized or non-regular files.
pub(super) fn read_transparent_hugepage_mode_from(path: &Path) -> &'static str {
    crate::fs_safe::read_string_bounded_strict(path, MAX_THP_READ_BYTES, false)
        .map(|s| parse_transparent_hugepage_mode(&s))
        .unwrap_or("unavailable")
}

pub(in crate::system_ops::health_audit) fn read_transparent_hugepage_mode() -> &'static str {
    read_transparent_hugepage_mode_from(Path::new("/sys/kernel/mm/transparent_hugepage/enabled"))
}

#[derive(Debug, Default)]
pub(in crate::system_ops::health_audit) struct SessionEnvAudit {
    pub present_ok: Vec<&'static str>,
    pub invalid: Vec<&'static str>,
}

pub(in crate::system_ops::health_audit) fn inspect_session_env_dropins(xdg_config_dir: &Path) -> SessionEnvAudit {
    let mut audit = SessionEnvAudit::default();
    let env_dir = xdg_config_dir.join("environment.d");
    let env_dir_is_symlink = fs::symlink_metadata(&env_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    type EnvDropinValidator = fn(&str) -> Result<(), SystemOpsError>;
    let checks: [(&str, &str, EnvDropinValidator); 2] = [
        (
            PROXY_DROPIN_REL_PATH,
            "60-niridesk-proxy.conf",
            validate_proxy_env_dropin_text,
        ),
        (
            USER_ENV_DROPIN_REL_PATH,
            "61-niridesk-user-env.conf",
            validate_user_env_dropin_text,
        ),
    ];

    for (rel, label, validator) in checks {
        let path = xdg_config_dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                audit.invalid.push(label);
                continue;
            }
        };
        if env_dir_is_symlink
            || meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.len() > MAX_AUDIT_CONFIG_BYTES
        {
            audit.invalid.push(label);
            continue;
        }
        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &path,
            MAX_AUDIT_CONFIG_BYTES as usize,
            true,
        ) else {
            audit.invalid.push(label);
            continue;
        };
        if validator(&raw).is_ok() {
            audit.present_ok.push(label);
        } else {
            audit.invalid.push(label);
        }
    }

    audit
}

pub(in crate::system_ops::health_audit) fn has_active_xe_psr_guard() -> bool {
    // Do not set `O_NOFOLLOW` on `/proc/*`: procfs paths may traverse symlinks.
    if let Ok(cmdline) = crate::fs_safe::read_string_bounded_strict(
        Path::new("/proc/cmdline"),
        MAX_PROC_CMDLINE_BYTES,
        false,
    ) && cmdline
        .split_whitespace()
        .any(|tok| tok == "xe.enable_psr=0")
    {
        return true;
    }
    if let Ok(entries) = fs::read_dir("/etc/modprobe.d") {
        for entry in entries.take(MAX_MODPROBE_SCAN_ENTRIES).flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("conf")
                && let Ok(txt) = crate::fs_safe::read_string_bounded_strict(
                    &path,
                    MAX_AUDIT_CONFIG_BYTES as usize,
                    false,
                )
            {
                for raw in txt.lines().take(MAX_MODPROBE_LINES_PER_FILE) {
                    let line = raw.split('#').next().unwrap_or("").trim();
                    let mut parts = line.split_whitespace();
                    if parts.next() == Some("options")
                        && parts.next() == Some("xe")
                        && parts.any(|tok| tok == "enable_psr=0")
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}
