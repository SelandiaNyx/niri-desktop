//! Zero-subprocess `/proc/modules` parser and isolated Studio drop-in governance for
//! `/etc/modules-load.d/99-niridesk-studio.conf` and `/etc/modprobe.d/99-niridesk-blacklist.conf`.
//!
//! - **What this file owns**: Strict kernel module name validation, critical boot/storage/input
//!   safety blocklist (`CRITICAL_PROTECTED_MODULES`), read-only probing, drop-in rendering, and
//!   Polkit `install -Dm0644` installation with pre-write backup.
//! - **Explicitly does NOT touch**: `.pacnew`/`.pacsave` scanning (`pac_files.rs`), stored `.bak`
//!   archive pruning (`config_backups.rs`), or unrelated drop-ins.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::pac_files::sanitize_display_path;
use crate::db::state_root_dir;
use crate::system_ops::{
    SystemOpsError, create_config_backup_bytes, ensure_command_available, run_pkexec_args,
    validate_staged_polkit_file, write_staged_polkit_file,
};

pub const PROC_MODULES_PATH: &str = "/proc/modules";
pub const MODULES_LOAD_STUDIO_PATH: &str = "/etc/modules-load.d/99-niridesk-studio.conf";
pub const MODPROBE_BLACKLIST_STUDIO_PATH: &str = "/etc/modprobe.d/99-niridesk-blacklist.conf";

const MAX_MODULE_NAME_LEN: usize = 64;
const MAX_PARSED_MODULES: usize = 4_096;
const MAX_HOLDERS_PER_MODULE: usize = 64;
pub(super) const MAX_CONFIGURED_MODULES: usize = 256;

/// Critical boot, root-filesystem, storage, and human-input kernel modules that must NEVER be
/// added to the automated Studio modprobe blacklist.
pub const CRITICAL_PROTECTED_MODULES: &[&str] = &[
    "ext4",
    "btrfs",
    "xfs",
    "vfat",
    "nvme",
    "nvme_core",
    "ahci",
    "sd_mod",
    "dm_mod",
    "usbcore",
    "xhci_hcd",
    "hid",
    "usbhid",
    "evdev",
    "atkbd",
];

/// Runtime state of a loaded Linux kernel module from `/proc/modules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelModuleState {
    Live,
    Loading,
    Unloading,
    Unknown(String),
}

/// Single parsed entry from `/proc/modules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedKernelModule {
    pub name: String,
    pub memory_bytes: u64,
    pub refcount: i64,
    pub holders: Vec<String>,
    pub state: KernelModuleState,
}

/// Full kernel module governance snapshot combining live `/proc/modules` and Studio drop-ins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelModulesSnapshot {
    pub loaded: Vec<LoadedKernelModule>,
    pub autoload_configured: Vec<String>,
    pub blacklisted_configured: Vec<String>,
}

/// Normalize `-` to `_` and ASCII-lowercase for kernel module equivalency matching.
fn normalize_module_key(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('-', "_")
}

/// Return `true` if `name` matches a critical boot, storage, or input kernel module in
/// [`CRITICAL_PROTECTED_MODULES`] (accounting for Linux `-` / `_` equivalence).
pub fn is_critical_protected_module(name: &str) -> bool {
    let key = normalize_module_key(name);
    CRITICAL_PROTECTED_MODULES
        .iter()
        .any(|&protected| protected == key)
}

/// Strictly validate a Linux kernel module name against `^[a-zA-Z0-9_][a-zA-Z0-9_-]{0,63}$`.
///
/// Rejecting a leading `-` prevents CLI flag/option confusion in `modprobe`/`rmmod` tooling.
pub fn validate_kernel_module_name(name: &str) -> Result<String, SystemOpsError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MODULE_NAME_LEN {
        let display = sanitize_display_path(name, MAX_MODULE_NAME_LEN);
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel module name '{display}' (expected 1..={MAX_MODULE_NAME_LEN} characters)"
        )));
    }
    if trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        let display = sanitize_display_path(trimmed, MAX_MODULE_NAME_LEN);
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel module name '{display}' (expected [a-zA-Z0-9_][a-zA-Z0-9_-]*)"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validate a kernel module name for blacklisting, rejecting critical boot/storage/input modules.
pub fn validate_blacklist_module_name(name: &str) -> Result<String, SystemOpsError> {
    let valid = validate_kernel_module_name(name)?;
    if is_critical_protected_module(&valid) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to blacklist critical boot, storage, or input module '{valid}'"
        )));
    }
    Ok(valid)
}

/// Parse `/proc/modules` text purely in-memory with zero subprocesses.
pub fn parse_proc_modules(raw: &str) -> Vec<LoadedKernelModule> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_PARSED_MODULES {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let name = sanitize_display_path(parts[0], MAX_MODULE_NAME_LEN);
        if name.is_empty() {
            continue;
        }
        let Ok(memory_bytes) = parts[1].parse::<u64>() else {
            continue;
        };
        let refcount = parts[2].parse::<i64>().unwrap_or(0);
        let holders = if parts[3] == "-" {
            Vec::new()
        } else {
            parts[3]
                .split(',')
                .map(|s| sanitize_display_path(s, MAX_MODULE_NAME_LEN))
                .filter(|s| !s.is_empty() && s != "-")
                .take(MAX_HOLDERS_PER_MODULE)
                .collect()
        };
        let state = match parts[4] {
            "Live" => KernelModuleState::Live,
            "Loading" => KernelModuleState::Loading,
            "Unloading" => KernelModuleState::Unloading,
            other => KernelModuleState::Unknown(sanitize_display_path(other, 32)),
        };
        out.push(LoadedKernelModule {
            name,
            memory_bytes,
            refcount,
            holders,
            state,
        });
    }
    out
}

/// Parse `/etc/modules-load.d/*.conf` entries, ignoring comments and invalid tokens.
pub fn parse_modules_load_conf(raw: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        if out.len() >= MAX_CONFIGURED_MODULES {
            break;
        }
        let without_comment = raw_line
            .split(['#', ';'])
            .next()
            .unwrap_or("")
            .trim();
        if without_comment.is_empty() {
            continue;
        }
        if let Ok(valid) = validate_kernel_module_name(without_comment) {
            let key = normalize_module_key(&valid);
            if seen.insert(key) {
                out.push(valid);
            }
        }
    }
    out
}

/// Render `/etc/modules-load.d/99-niridesk-studio.conf` after validating every module name.
pub fn render_modules_load_conf(modules: &[String]) -> Result<String, SystemOpsError> {
    let mut seen = BTreeSet::new();
    let mut clean = Vec::new();
    for raw in modules {
        let valid = validate_kernel_module_name(raw)?;
        let key = normalize_module_key(&valid);
        if seen.insert(key) {
            if clean.len() >= MAX_CONFIGURED_MODULES {
                return Err(SystemOpsError::Validation(format!(
                    "at most {MAX_CONFIGURED_MODULES} unique autoload modules may be configured"
                )));
            }
            clean.push(valid);
        }
    }
    let mut out = String::from(
        "# Managed by NiriDesk Studio · Boot Auto-Load Kernel Modules\n\
         # Clear entries or remove this drop-in to restore default kernel module loading.\n",
    );
    for m in clean {
        out.push_str(&m);
        out.push('\n');
    }
    Ok(out)
}

/// Parse `blacklist <module>` lines from `/etc/modprobe.d/*.conf`.
pub fn parse_modprobe_blacklist_conf(raw: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        if out.len() >= MAX_CONFIGURED_MODULES {
            break;
        }
        let uncommented = raw_line.split('#').next().unwrap_or("").trim();
        if uncommented.is_empty() {
            continue;
        }
        let mut parts = uncommented.split_whitespace();
        let Some(directive) = parts.next() else {
            continue;
        };
        let Some(mod_name) = parts.next() else {
            continue;
        };
        if directive == "blacklist"
            && parts.next().is_none()
            && let Ok(valid) = validate_kernel_module_name(mod_name)
        {
            let key = normalize_module_key(&valid);
            if seen.insert(key) {
                out.push(valid);
            }
        }
    }
    out
}

/// Render `/etc/modprobe.d/99-niridesk-blacklist.conf` after validating names and enforcing
/// [`CRITICAL_PROTECTED_MODULES`].
pub fn render_modprobe_blacklist_conf(modules: &[String]) -> Result<String, SystemOpsError> {
    let mut seen = BTreeSet::new();
    let mut clean = Vec::new();
    for raw in modules {
        let valid = validate_blacklist_module_name(raw)?;
        let key = normalize_module_key(&valid);
        if seen.insert(key) {
            if clean.len() >= MAX_CONFIGURED_MODULES {
                return Err(SystemOpsError::Validation(format!(
                    "at most {MAX_CONFIGURED_MODULES} unique blacklisted modules may be configured"
                )));
            }
            clean.push(valid);
        }
    }
    let mut out = String::from(
        "# Managed by NiriDesk Studio · Kernel Module Blacklist Drop-In\n\
         # Critical boot, storage, and input modules are safeguarded from blacklisting.\n",
    );
    for m in clean {
        out.push_str("blacklist ");
        out.push_str(&m);
        out.push('\n');
    }
    Ok(out)
}

/// Probe live `/proc/modules`, `/etc/modules-load.d/99-niridesk-studio.conf`, and
/// `/etc/modprobe.d/99-niridesk-blacklist.conf` in read-only mode with zero subprocesses.
pub fn probe_kernel_modules() -> KernelModulesSnapshot {
    probe_kernel_modules_in(
        Path::new(PROC_MODULES_PATH),
        Path::new(MODULES_LOAD_STUDIO_PATH),
        Path::new(MODPROBE_BLACKLIST_STUDIO_PATH),
    )
}

/// Testable kernel module probe against explicit paths.
pub fn probe_kernel_modules_in(
    proc_modules_path: &Path,
    modules_load_path: &Path,
    modprobe_blacklist_path: &Path,
) -> KernelModulesSnapshot {
    let loaded = crate::fs_safe::read_string_bounded_strict(proc_modules_path, 512 * 1024, false)
        .map(|s| parse_proc_modules(&s))
        .unwrap_or_default();
    let autoload_configured =
        crate::fs_safe::read_string_bounded_strict(modules_load_path, 256 * 1024, false)
            .map(|s| parse_modules_load_conf(&s))
            .unwrap_or_default();
    let blacklisted_configured =
        crate::fs_safe::read_string_bounded_strict(modprobe_blacklist_path, 256 * 1024, false)
            .map(|s| parse_modprobe_blacklist_conf(&s))
            .unwrap_or_default();

    KernelModulesSnapshot {
        loaded,
        autoload_configured,
        blacklisted_configured,
    }
}

/// Build validated `pkexec` argv (`install -Dm0644`, no shell) for `MODULES_LOAD_STUDIO_PATH`.
pub fn build_modules_load_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        MODULES_LOAD_STUDIO_PATH.to_string(),
    ])
}

/// Build validated `pkexec` argv (`install -Dm0644`, no shell) for `MODPROBE_BLACKLIST_STUDIO_PATH`.
pub fn build_modprobe_blacklist_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        MODPROBE_BLACKLIST_STUDIO_PATH.to_string(),
    ])
}

fn backup_existing_dropin_in(
    target: &Path,
    backups_root: &Path,
    spec_id: &str,
) -> Result<(), SystemOpsError> {
    if let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(target, 256 * 1024, true) {
        let _ = create_config_backup_bytes(backups_root, spec_id, &bytes)?;
    }
    Ok(())
}

/// Validate, back up, and write `/etc/modules-load.d/99-niridesk-studio.conf` via Polkit.
pub async fn apply_modules_load_via_polkit(modules: &[String]) -> Result<(), SystemOpsError> {
    let rendered = render_modules_load_conf(modules)?;
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install is unavailable".into(),
        ));
    }
    let backups_root = state_root_dir().join("config-backups");
    backup_existing_dropin_in(
        Path::new(MODULES_LOAD_STUDIO_PATH),
        &backups_root,
        crate::system_ops::SPEC_ID_MODULES_LOAD,
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_modules_load_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

/// Validate (enforcing [`CRITICAL_PROTECTED_MODULES`]), back up, and write
/// `/etc/modprobe.d/99-niridesk-blacklist.conf` via Polkit.
pub async fn apply_modprobe_blacklist_via_polkit(modules: &[String]) -> Result<(), SystemOpsError> {
    let rendered = render_modprobe_blacklist_conf(modules)?;
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install is unavailable".into(),
        ));
    }
    let backups_root = state_root_dir().join("config-backups");
    backup_existing_dropin_in(
        Path::new(MODPROBE_BLACKLIST_STUDIO_PATH),
        &backups_root,
        crate::system_ops::SPEC_ID_MODPROBE_BLACKLIST,
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_modprobe_blacklist_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}
