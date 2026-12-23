//! Arch Linux `.pacnew`/`.pacsave` Scanner & Safe Resolver plus Linux Kernel Modules Inspector
//! and Isolated Drop-In Governance (`arch_maintenance`).
//!
//! - **What this file owns**:
//!   1. Bounded recursive `/etc` scanner (`scan_pac_files`, `scan_pac_files_in`,
//!      `scan_pac_files_in_with_limits`) discovering `*.pacnew` and `*.pacsave` files up to
//!      depth `4` and bounded entry count, silently skipping permission-denied root-only
//!      subdirectories without failing, pairing each entry with its live config, generating
//!      unified diffs (`generate_unified_diff`), and providing Polkit-authenticated (`pkexec`)
//!      transactional resolution (`apply_pacnew_via_polkit`, `remove_pac_file_via_polkit`) with
//!      pre-mutation backups in `$XDG_STATE_HOME/niridesk/config-backups/`.
//!   2. Zero-subprocess `/proc/modules` parser (`parse_proc_modules`, `probe_loaded_kernel_modules`)
//!      and isolated drop-in management for `/etc/modules-load.d/99-niridesk-studio.conf` (boot
//!      auto-load) and `/etc/modprobe.d/99-niridesk-blacklist.conf` (module blacklist), enforcing
//!      strict module-name validation (`^[a-zA-Z0-9_-]{1,64}$`), a safety blocklist protecting
//!      critical boot/storage/input modules (`CRITICAL_PROTECTED_MODULES`), backup-before-write,
//!      and `pkexec` installation.
//!   3. Containment-checked helpers (`list_all_config_backups`, `read_stored_config_backup`,
//!      `delete_stored_config_backup`) for inspecting and pruning local `.bak` archives under
//!      `$XDG_STATE_HOME/niridesk/config-backups/`.
//! - **Explicitly does NOT touch**: Never follows directory symlinks or writes/reads outside
//!   `/etc` (for `/etc` maintenance) or outside `$XDG_STATE_HOME/niridesk/config-backups/`
//!   (for backup pruning); rejects `..` traversal and symlink escapes; never overwrites critical
//!   authentication/credential files (`shadow`, `gshadow`, `passwd`, `group`, `sudoers`,
//!   `polkit-1`, `crypttab`) via automated `.pacnew` apply; never modifies unrelated drop-ins.
//! - **Fault-isolation & safety boundaries**: All filesystem probes degrade cleanly on missing
//!   files or `PermissionDenied`; unit tests operate purely against temporary fixture directories
//!   and never touch host `/etc` or invoke `pkexec`.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::system_ops::config_manager::is_sensitive_etc_path;
use crate::system_ops::{
    ConfigBackupMeta, SystemOpsError, create_config_backup_bytes, ensure_command_available,
    generate_unified_diff, run_pkexec_args, validate_staged_polkit_file, write_staged_polkit_file,
};

pub const ETC_ROOT_PATH: &str = "/etc";
pub const PROC_MODULES_PATH: &str = "/proc/modules";
pub const MODULES_LOAD_STUDIO_PATH: &str = "/etc/modules-load.d/99-niridesk-studio.conf";
pub const MODPROBE_BLACKLIST_STUDIO_PATH: &str = "/etc/modprobe.d/99-niridesk-blacklist.conf";

pub const PACNEW_SCAN_MAX_DEPTH: usize = 4;
pub const PACNEW_SCAN_MAX_ENTRIES: usize = 16_384;
const MAX_PAC_FILE_BYTES: usize = 1024 * 1024;
const MAX_MODULE_NAME_LEN: usize = 64;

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

const APPLY_PACNEW_PKEXEC_SCRIPT: &str = "[ -f \"$1\" ] && [ ! -L \"$1\" ] && [ ! -d \"$2\" ] && [ ! -L \"$2\" ] && if [ -e \"$2\" ]; then chmod --reference=\"$2\" \"$1\" && chown --reference=\"$2\" \"$1\"; fi && mv -f \"$1\" \"$2\"";

// ---------------------------------------------------------------------------
// 1. Arch `.pacnew` / `.pacsave` Scanner & Safe Transactional Resolver
// ---------------------------------------------------------------------------

/// Package-upgrade residual config file type under `/etc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacFileKind {
    Pacnew,
    Pacsave,
}

impl PacFileKind {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Pacnew => ".pacnew",
            Self::Pacsave => ".pacsave",
        }
    }
}

/// Discovered `.pacnew` or `.pacsave` file paired with its live target under `/etc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacFileEntry {
    pub kind: PacFileKind,
    pub pac_path: PathBuf,
    pub live_path: PathBuf,
    pub relative_pac_path: String,
    pub relative_live_path: String,
    pub live_exists: bool,
    pub requires_root_read: bool,
    pub is_binary: bool,
    pub is_sensitive_auth: bool,
    pub identical: bool,
    pub diff_text: Option<String>,
}

/// Summary report returned by [`scan_pac_files`] / [`scan_pac_files_in`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacScanReport {
    pub entries: Vec<PacFileEntry>,
    pub skipped_unreadable_dirs: usize,
    pub scanned_entries: usize,
    pub truncated_by_limit: bool,
}

fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::ParentDir))
}

fn detect_pac_kind_and_live_name(file_name: &str) -> Option<(PacFileKind, String)> {
    if let Some(stem) = file_name.strip_suffix(".pacnew")
        && !stem.is_empty()
    {
        return Some((PacFileKind::Pacnew, stem.to_string()));
    }
    if let Some(stem) = file_name.strip_suffix(".pacsave")
        && !stem.is_empty()
    {
        return Some((PacFileKind::Pacsave, stem.to_string()));
    }
    None
}

fn read_utf8_file_bounded(path: &Path) -> Result<String, PacReadIssue> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::PermissionDenied {
            PacReadIssue::PermissionDenied
        } else {
            PacReadIssue::Unreadable
        }
    })?;
    if meta.len() as usize > MAX_PAC_FILE_BYTES {
        return Err(PacReadIssue::BinaryOrOversized);
    }
    let bytes = fs::read(path).map_err(|e| {
        if e.kind() == ErrorKind::PermissionDenied {
            PacReadIssue::PermissionDenied
        } else {
            PacReadIssue::Unreadable
        }
    })?;
    String::from_utf8(bytes).map_err(|_| PacReadIssue::BinaryOrOversized)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PacReadIssue {
    PermissionDenied,
    BinaryOrOversized,
    Unreadable,
}

/// Scan host `/etc` (bounded depth `4`, bounded entries `16_384`) for `*.pacnew` and `*.pacsave`.
pub fn scan_pac_files() -> PacScanReport {
    scan_pac_files_in(Path::new(ETC_ROOT_PATH))
}

/// Scan `etc_root` using the default depth (`4`) and entry-count (`16_384`) bounds.
pub fn scan_pac_files_in(etc_root: &Path) -> PacScanReport {
    scan_pac_files_in_with_limits(etc_root, PACNEW_SCAN_MAX_DEPTH, PACNEW_SCAN_MAX_ENTRIES)
}

/// Testable bounded recursive scanner for `*.pacnew` and `*.pacsave` files under `etc_root`.
///
/// Silently skips permission-denied root-only subdirectories and never follows directory symlinks
/// or symlinks escaping `etc_root`.
pub fn scan_pac_files_in_with_limits(
    etc_root: &Path,
    max_depth: usize,
    max_entries: usize,
) -> PacScanReport {
    let mut report = PacScanReport::default();
    let Ok(canon_etc) = fs::canonicalize(etc_root) else {
        return report;
    };
    if !canon_etc.is_dir() || max_entries == 0 {
        return report;
    }

    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((etc_root.to_path_buf(), 0));

    while let Some((dir, depth)) = queue.pop_front() {
        if report.scanned_entries >= max_entries {
            report.truncated_by_limit = true;
            break;
        }
        let Ok(canon_dir) = fs::canonicalize(&dir) else {
            continue;
        };
        if !canon_dir.starts_with(&canon_etc) {
            continue;
        }

        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                if err.kind() == ErrorKind::PermissionDenied {
                    report.skipped_unreadable_dirs += 1;
                }
                continue;
            }
        };

        let mut children: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
        children.sort();

        for path in children {
            if report.scanned_entries >= max_entries {
                report.truncated_by_limit = true;
                break;
            }
            report.scanned_entries += 1;

            if has_parent_dir_traversal(&path) || !path.starts_with(etc_root) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            // Never follow symlinks during `/etc` scan to prevent cycles or out-of-tree escapes.
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth < max_depth {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }

            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some((kind, live_name)) = detect_pac_kind_and_live_name(fname) else {
                continue;
            };

            let live_path = path.with_file_name(&live_name);
            if has_parent_dir_traversal(&live_path) || !live_path.starts_with(etc_root) {
                continue;
            }

            let rel_pac = path
                .strip_prefix(etc_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let rel_live = live_path
                .strip_prefix(etc_root)
                .unwrap_or(&live_path)
                .to_string_lossy()
                .into_owned();
            let is_sensitive_auth = is_sensitive_etc_path(&path) || is_sensitive_etc_path(&live_path);

            let live_meta = fs::symlink_metadata(&live_path).ok();
            let live_exists = live_meta.is_some();
            let live_escapes_etc = live_meta.as_ref().is_some_and(|m| {
                m.file_type().is_symlink()
                    && fs::canonicalize(&live_path).map_or(true, |c| !c.starts_with(&canon_etc))
            });
            if live_escapes_etc {
                continue;
            }

            let mut requires_root_read = false;
            let mut is_binary = false;
            let mut identical = false;
            let mut diff_text = None;

            match read_utf8_file_bounded(&path) {
                Ok(pac_txt) => {
                    if live_exists {
                        match read_utf8_file_bounded(&live_path) {
                            Ok(live_txt) => {
                                identical = live_txt == pac_txt;
                                diff_text = Some(generate_unified_diff(
                                    &live_txt,
                                    &pac_txt,
                                    &rel_live,
                                ));
                            }
                            Err(PacReadIssue::PermissionDenied) => {
                                requires_root_read = true;
                            }
                            Err(PacReadIssue::BinaryOrOversized) => {
                                is_binary = true;
                            }
                            Err(PacReadIssue::Unreadable) => {}
                        }
                    } else {
                        diff_text = Some(generate_unified_diff("", &pac_txt, &rel_live));
                    }
                }
                Err(PacReadIssue::PermissionDenied) => {
                    requires_root_read = true;
                }
                Err(PacReadIssue::BinaryOrOversized) => {
                    is_binary = true;
                }
                Err(PacReadIssue::Unreadable) => {}
            }

            report.entries.push(PacFileEntry {
                kind,
                pac_path: path,
                live_path,
                relative_pac_path: rel_pac,
                relative_live_path: rel_live,
                live_exists,
                requires_root_read,
                is_binary,
                is_sensitive_auth,
                identical,
                diff_text,
            });
        }
    }

    report
        .entries
        .sort_by(|a, b| a.relative_pac_path.cmp(&b.relative_pac_path));
    report
}

/// Strictly validate that `pac_path` is a safe, non-symlink regular `.pacnew`/`.pacsave` file
/// strictly inside `etc_root` (zero `..` traversal and zero symlink escapes), returning
/// `(validated_pac_path, derived_live_path)`.
pub fn validate_etc_pac_path(
    etc_root: &Path,
    pac_path: &Path,
    expected_kind: Option<PacFileKind>,
) -> Result<(PathBuf, PathBuf), SystemOpsError> {
    if !etc_root.is_absolute() || !pac_path.is_absolute() {
        return Err(SystemOpsError::PermissionDenied(
            "pacnew/pacsave path and /etc root must be absolute".into(),
        ));
    }
    if has_parent_dir_traversal(etc_root) || has_parent_dir_traversal(pac_path) {
        return Err(SystemOpsError::PermissionDenied(
            "refusing '..' path traversal in /etc pacnew operation".into(),
        ));
    }
    if pac_path.to_string_lossy().contains('\0') {
        return Err(SystemOpsError::Validation(
            "path contains NUL byte".into(),
        ));
    }
    if !pac_path.starts_with(etc_root) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing access outside {}: {}",
            etc_root.display(),
            pac_path.display()
        )));
    }

    let Some(fname) = pac_path.file_name().and_then(|s| s.to_str()) else {
        return Err(SystemOpsError::Validation(
            "missing pacnew/pacsave file name".into(),
        ));
    };
    let Some((kind, live_name)) = detect_pac_kind_and_live_name(fname) else {
        return Err(SystemOpsError::Validation(format!(
            "expected *.pacnew or *.pacsave filename, got {fname}"
        )));
    };
    if let Some(req_kind) = expected_kind
        && kind != req_kind
    {
        return Err(SystemOpsError::Validation(format!(
            "action requires {} file, got {}",
            req_kind.suffix(),
            pac_path.display()
        )));
    }

    let canon_etc = fs::canonicalize(etc_root).map_err(|_| {
        SystemOpsError::PermissionDenied(format!(
            "unable to canonicalize {}",
            etc_root.display()
        ))
    })?;
    let parent = pac_path.parent().ok_or_else(|| {
        SystemOpsError::PermissionDenied("missing parent directory under /etc".into())
    })?;
    let canon_parent = fs::canonicalize(parent).map_err(|_| {
        SystemOpsError::PermissionDenied(format!(
            "unreadable or missing parent directory {}",
            parent.display()
        ))
    })?;
    if !canon_parent.starts_with(&canon_etc) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlink escape outside {}: {}",
            etc_root.display(),
            pac_path.display()
        )));
    }

    let meta = fs::symlink_metadata(pac_path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "pacnew/pacsave target must be a regular non-symlink file: {}",
            pac_path.display()
        )));
    }

    let live_path = pac_path.with_file_name(live_name);
    if has_parent_dir_traversal(&live_path) || !live_path.starts_with(etc_root) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "derived live config path escaped {}: {}",
            etc_root.display(),
            live_path.display()
        )));
    }

    Ok((pac_path.to_path_buf(), live_path))
}

fn sanitize_pac_backup_spec_id(etc_root: &Path, path: &Path, role: &str) -> String {
    let rel = path
        .strip_prefix(etc_root)
        .unwrap_or(path)
        .to_string_lossy();
    let clean: String = rel
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("pac.{clean}.{role}")
}

/// Build validated `pkexec` argv for applying a `.pacnew` file atomically over its live config.
pub fn build_apply_pacnew_polkit_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    let (valid_pac, live_path) =
        validate_etc_pac_path(etc_root, pac_path, Some(PacFileKind::Pacnew))?;
    if is_sensitive_etc_path(&valid_pac) || is_sensitive_etc_path(&live_path) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing automated overwrite of critical authentication/credential file: {}",
            live_path.display()
        )));
    }
    if let Ok(live_meta) = fs::symlink_metadata(&live_path)
        && live_meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing automated overwrite of symlink target: {}",
            live_path.display()
        )));
    }

    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        APPLY_PACNEW_PKEXEC_SCRIPT.to_string(),
        "niridesk-pacnew-apply".to_string(),
        valid_pac.to_string_lossy().into_owned(),
        live_path.to_string_lossy().into_owned(),
    ])
}

/// Build validated `pkexec` argv for removing an obsolete `.pacnew`/`.pacsave` file (no shell).
pub fn build_remove_pac_polkit_args(
    etc_root: &Path,
    pac_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    let (valid_pac, _) = validate_etc_pac_path(etc_root, pac_path, None)?;
    Ok(vec![
        "rm".to_string(),
        "-f".to_string(),
        "--".to_string(),
        valid_pac.to_string_lossy().into_owned(),
    ])
}

/// Validate `.pacnew` application, back up both live config (if present) and `.pacnew` to
/// `backups_root`, and return `(backup_metas, pkexec_args)`.
pub fn prepare_pacnew_apply_in(
    etc_root: &Path,
    backups_root: &Path,
    pac_path: &Path,
) -> Result<(Vec<ConfigBackupMeta>, Vec<String>), SystemOpsError> {
    let args = build_apply_pacnew_polkit_args(etc_root, pac_path)?;
    let (valid_pac, live_path) =
        validate_etc_pac_path(etc_root, pac_path, Some(PacFileKind::Pacnew))?;

    let pac_bytes = fs::read(&valid_pac).map_err(|e| {
        if e.kind() == ErrorKind::PermissionDenied {
            SystemOpsError::PermissionDenied(format!(
                "root read privileges required to back up {} before applying",
                valid_pac.display()
            ))
        } else {
            SystemOpsError::Io(e)
        }
    })?;

    let live_bytes_opt = if live_path.exists() {
        Some(fs::read(&live_path).map_err(|e| {
            if e.kind() == ErrorKind::PermissionDenied {
                SystemOpsError::PermissionDenied(format!(
                    "root read privileges required to back up {} before overwriting",
                    live_path.display()
                ))
            } else {
                SystemOpsError::Io(e)
            }
        })?)
    } else {
        None
    };

    let mut backups = Vec::with_capacity(2);
    if let Some(live_bytes) = live_bytes_opt {
        let live_spec = sanitize_pac_backup_spec_id(etc_root, &live_path, "live");
        backups.push(create_config_backup_bytes(
            backups_root,
            &live_spec,
            &live_bytes,
        )?);
    }
    let pac_spec = sanitize_pac_backup_spec_id(etc_root, &valid_pac, "pacnew");
    backups.push(create_config_backup_bytes(
        backups_root,
        &pac_spec,
        &pac_bytes,
    )?);

    Ok((backups, args))
}

/// Validate `.pacnew`/`.pacsave` removal, back up its bytes to `backups_root`, and return
/// `(backup_meta, pkexec_args)`.
pub fn prepare_pac_remove_in(
    etc_root: &Path,
    backups_root: &Path,
    pac_path: &Path,
) -> Result<(ConfigBackupMeta, Vec<String>), SystemOpsError> {
    let args = build_remove_pac_polkit_args(etc_root, pac_path)?;
    let (valid_pac, live_path) = validate_etc_pac_path(etc_root, pac_path, None)?;

    let pac_bytes = fs::read(&valid_pac).map_err(|e| {
        if e.kind() == ErrorKind::PermissionDenied {
            SystemOpsError::PermissionDenied(format!(
                "root read privileges required to back up {} before removal",
                valid_pac.display()
            ))
        } else {
            SystemOpsError::Io(e)
        }
    })?;

    let role = if valid_pac
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.ends_with(".pacsave"))
    {
        "pacsave"
    } else {
        "pacnew"
    };
    let spec = sanitize_pac_backup_spec_id(etc_root, &live_path, role);
    let meta = create_config_backup_bytes(backups_root, &spec, &pac_bytes)?;
    Ok((meta, args))
}

/// Back up both the live `/etc` config and `.pacnew` to `$XDG_STATE_HOME/niridesk/config-backups/`
/// and atomically apply `.pacnew` over the live config via Polkit `pkexec`.
pub async fn apply_pacnew_via_polkit(
    pac_path: &Path,
) -> Result<Vec<ConfigBackupMeta>, SystemOpsError> {
    if !ensure_command_available("mv") || !ensure_command_available("chmod") {
        return Err(SystemOpsError::CommandFailed(
            "required system file tools (mv/chmod) are unavailable".into(),
        ));
    }
    let pac_owned = pac_path.to_path_buf();
    let (backups, args) = tokio::task::spawn_blocking(move || {
        let backups_root = state_root_dir().join("config-backups");
        prepare_pacnew_apply_in(Path::new(ETC_ROOT_PATH), &backups_root, &pac_owned)
    })
    .await
    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))??;

    run_pkexec_args(&args).await?;
    Ok(backups)
}

/// Back up an obsolete `.pacnew`/`.pacsave` file under `/etc` to
/// `$XDG_STATE_HOME/niridesk/config-backups/` and remove it via Polkit `pkexec`.
pub async fn remove_pac_file_via_polkit(
    pac_path: &Path,
) -> Result<ConfigBackupMeta, SystemOpsError> {
    if !ensure_command_available("rm") {
        return Err(SystemOpsError::CommandFailed("rm is unavailable".into()));
    }
    let pac_owned = pac_path.to_path_buf();
    let (meta, args) = tokio::task::spawn_blocking(move || {
        let backups_root = state_root_dir().join("config-backups");
        prepare_pac_remove_in(Path::new(ETC_ROOT_PATH), &backups_root, &pac_owned)
    })
    .await
    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))??;

    run_pkexec_args(&args).await?;
    Ok(meta)
}

// ---------------------------------------------------------------------------
// 2. Kernel Modules Inspector (`/proc/modules`) & Isolated Drop-In Governance
// ---------------------------------------------------------------------------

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

/// Strictly validate a Linux kernel module name against `^[a-zA-Z0-9_-]{1,64}$`.
pub fn validate_kernel_module_name(name: &str) -> Result<String, SystemOpsError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MODULE_NAME_LEN {
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel module name '{name}' (expected 1..={MAX_MODULE_NAME_LEN} characters)"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel module name '{trimmed}' (only [a-zA-Z0-9_-] allowed)"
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
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let name = parts[0].to_string();
        let Ok(memory_bytes) = parts[1].parse::<u64>() else {
            continue;
        };
        let refcount = parts[2].parse::<i64>().unwrap_or(0);
        let holders = if parts[3] == "-" {
            Vec::new()
        } else {
            parts[3]
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "-")
                .map(ToString::to_string)
                .collect()
        };
        let state = match parts[4] {
            "Live" => KernelModuleState::Live,
            "Loading" => KernelModuleState::Loading,
            "Unloading" => KernelModuleState::Unloading,
            other => KernelModuleState::Unknown(other.to_string()),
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
    let loaded = fs::read_to_string(proc_modules_path)
        .map(|s| parse_proc_modules(&s))
        .unwrap_or_default();
    let autoload_configured = fs::read_to_string(modules_load_path)
        .map(|s| parse_modules_load_conf(&s))
        .unwrap_or_default();
    let blacklisted_configured = fs::read_to_string(modprobe_blacklist_path)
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
    if target.is_file()
        && let Ok(bytes) = fs::read(target)
    {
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

// ---------------------------------------------------------------------------
// 3. Config Backup Archive Inspector (`$XDG_STATE_HOME/niridesk/config-backups/`)
// ---------------------------------------------------------------------------

/// Metadata record for an individual `.bak` file stored under `config-backups/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredConfigBackupItem {
    pub spec_id: String,
    pub backup_id: String,
    pub created_at_ms: u64,
    pub byte_len: u64,
    pub backup_path: PathBuf,
}

/// List up to `limit` newest `.bak` files across all specs under
/// `$XDG_STATE_HOME/niridesk/config-backups/`.
pub fn list_all_config_backups(limit: usize) -> Vec<StoredConfigBackupItem> {
    let root = state_root_dir().join("config-backups");
    list_all_config_backups_in(&root, limit)
}

/// Testable backup archive scanner under `backups_root`.
pub fn list_all_config_backups_in(backups_root: &Path, limit: usize) -> Vec<StoredConfigBackupItem> {
    let Ok(spec_dirs) = fs::read_dir(backups_root) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for dir_entry in spec_dirs.flatten() {
        let dir_path = dir_entry.path();
        let Ok(dir_meta) = fs::symlink_metadata(&dir_path) else {
            continue;
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            continue;
        }
        let spec_id = dir_entry.file_name().to_string_lossy().into_owned();
        let Ok(files) = fs::read_dir(&dir_path) else {
            continue;
        };
        for file_entry in files.flatten() {
            let fpath = file_entry.path();
            if fpath.extension().and_then(|e| e.to_str()) != Some("bak") {
                continue;
            }
            let Ok(fmeta) = fs::symlink_metadata(&fpath) else {
                continue;
            };
            if fmeta.file_type().is_symlink() || !fmeta.is_file() {
                continue;
            }
            let backup_id = file_entry.file_name().to_string_lossy().into_owned();
            let created_at_ms = backup_id
                .trim_end_matches(".bak")
                .parse::<u64>()
                .unwrap_or(0);
            items.push(StoredConfigBackupItem {
                spec_id: spec_id.clone(),
                backup_id,
                created_at_ms,
                byte_len: fmeta.len(),
                backup_path: fpath,
            });
        }
    }

    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.spec_id.cmp(&b.spec_id))
            .then_with(|| b.backup_id.cmp(&a.backup_id))
    });
    items.truncate(limit);
    items
}

fn validate_backup_item_path(backups_root: &Path, path: &Path) -> Result<PathBuf, SystemOpsError> {
    if !path.is_absolute()
        || has_parent_dir_traversal(path)
        || path.extension().and_then(|e| e.to_str()) != Some("bak")
    {
        return Err(SystemOpsError::PermissionDenied(
            "invalid config backup path".into(),
        ));
    }
    let canon_root = fs::canonicalize(backups_root)
        .map_err(|_| SystemOpsError::PermissionDenied("config-backups root unavailable".into()))?;
    let parent = path
        .parent()
        .ok_or_else(|| SystemOpsError::PermissionDenied("missing backup spec folder".into()))?;
    let canon_parent = fs::canonicalize(parent)
        .map_err(|_| SystemOpsError::PermissionDenied("invalid backup spec folder".into()))?;
    if !canon_parent.starts_with(&canon_root) || canon_parent == canon_root {
        return Err(SystemOpsError::PermissionDenied(
            "backup path escapes config-backups root".into(),
        ));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(
            "backup target must be a regular non-symlink .bak file".into(),
        ));
    }
    Ok(path.to_path_buf())
}

/// Read the UTF-8 contents of a stored `.bak` file under `$XDG_STATE_HOME/niridesk/config-backups/`.
pub fn read_stored_config_backup(path: &Path) -> Result<String, SystemOpsError> {
    let root = state_root_dir().join("config-backups");
    read_stored_config_backup_in(&root, path)
}

/// Testable containment-checked backup reader.
pub fn read_stored_config_backup_in(
    backups_root: &Path,
    path: &Path,
) -> Result<String, SystemOpsError> {
    let valid = validate_backup_item_path(backups_root, path)?;
    match read_utf8_file_bounded(&valid) {
        Ok(text) => Ok(text),
        Err(PacReadIssue::BinaryOrOversized) => Err(SystemOpsError::Validation(
            "backup payload is binary or exceeds preview size limit".into(),
        )),
        Err(PacReadIssue::PermissionDenied) => Err(SystemOpsError::PermissionDenied(
            "permission denied reading backup file".into(),
        )),
        Err(PacReadIssue::Unreadable) => Err(SystemOpsError::Io(std::io::Error::other(
            "failed reading backup file",
        ))),
    }
}

/// Delete a stored `.bak` file strictly contained under `$XDG_STATE_HOME/niridesk/config-backups/`.
pub fn delete_stored_config_backup(path: &Path) -> Result<(), SystemOpsError> {
    let root = state_root_dir().join("config-backups");
    delete_stored_config_backup_in(&root, path)
}

/// Testable containment-checked backup deleter.
pub fn delete_stored_config_backup_in(
    backups_root: &Path,
    path: &Path,
) -> Result<(), SystemOpsError> {
    let valid = validate_backup_item_path(backups_root, path)?;
    fs::remove_file(valid)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn scans_pacnew_pacsave_respecting_depth_bounds_permissions_and_symlinks() {
        let tmp = unique_tmp_dir("pac-scan");
        let etc_dir = tmp.join("etc");
        let outside_dir = tmp.join("outside");
        fs::create_dir_all(&etc_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();

        // Depth 0: live + .pacnew with diff, plus identical .pacnew, plus orphan .pacsave
        fs::write(etc_dir.join("pacman.conf"), "[options]\nParallelDownloads = 5\n").unwrap();
        fs::write(
            etc_dir.join("pacman.conf.pacnew"),
            "[options]\nParallelDownloads = 5\nColor\n",
        )
        .unwrap();
        fs::write(etc_dir.join("same.conf"), "key = 1\n").unwrap();
        fs::write(etc_dir.join("same.conf.pacnew"), "key = 1\n").unwrap();
        fs::write(etc_dir.join("oldpkg.conf.pacsave"), "legacy = true\n").unwrap();

        // Depth 4 (still within max_depth=4): /etc/d1/d2/d3/d4/nested.conf.pacnew
        let d4 = etc_dir.join("d1/d2/d3/d4");
        fs::create_dir_all(&d4).unwrap();
        fs::write(d4.join("nested.conf"), "a = 1\n").unwrap();
        fs::write(d4.join("nested.conf.pacnew"), "a = 2\n").unwrap();

        // Depth 5 (beyond max_depth=4): must NOT be visited!
        let d5 = d4.join("d5");
        fs::create_dir_all(&d5).unwrap();
        fs::write(d5.join("too_deep.conf.pacnew"), "deep = 1\n").unwrap();

        // Symlink escape inside /etc pointing outside: must be skipped!
        fs::write(outside_dir.join("secret.conf.pacnew"), "secret\n").unwrap();
        std::os::unix::fs::symlink(&outside_dir, etc_dir.join("escape_dir")).unwrap();
        std::os::unix::fs::symlink(
            outside_dir.join("secret.conf.pacnew"),
            etc_dir.join("escape_file.conf.pacnew"),
        )
        .unwrap();

        // Unreadable file (0000) -> flagged `requires_root_read` cleanly without failing
        let root_only_file = etc_dir.join("secret_app.conf.pacnew");
        fs::write(&root_only_file, "hidden\n").unwrap();
        fs::set_permissions(&root_only_file, fs::Permissions::from_mode(0o000)).unwrap();

        // Permission-denied root-only subdir -> silently skipped without failing
        let locked_dir = etc_dir.join("locked_subdir");
        fs::create_dir_all(&locked_dir).unwrap();
        fs::write(locked_dir.join("inner.conf.pacnew"), "x\n").unwrap();
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();

        let report = scan_pac_files_in(&etc_dir);

        // Restore permissions before assertions/cleanup so cleanup never leaks temp files
        let _ = fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(&root_only_file, fs::Permissions::from_mode(0o644));

        assert!(!report.truncated_by_limit);
        let rels: Vec<&str> = report
            .entries
            .iter()
            .map(|e| e.relative_pac_path.as_str())
            .collect();

        assert!(rels.contains(&"pacman.conf.pacnew"));
        assert!(rels.contains(&"same.conf.pacnew"));
        assert!(rels.contains(&"oldpkg.conf.pacsave"));
        assert!(rels.contains(&"d1/d2/d3/d4/nested.conf.pacnew"));
        assert!(!rels.iter().any(|r| r.contains("too_deep")));
        assert!(!rels.iter().any(|r| r.contains("escape")));

        let pac = report
            .entries
            .iter()
            .find(|e| e.relative_pac_path == "pacman.conf.pacnew")
            .unwrap();
        assert_eq!(pac.kind, PacFileKind::Pacnew);
        assert!(pac.live_exists);
        assert!(!pac.identical);
        assert!(pac.diff_text.as_deref().unwrap().contains("+Color"));

        let same = report
            .entries
            .iter()
            .find(|e| e.relative_pac_path == "same.conf.pacnew")
            .unwrap();
        assert!(same.identical);

        let pacsave = report
            .entries
            .iter()
            .find(|e| e.relative_pac_path == "oldpkg.conf.pacsave")
            .unwrap();
        assert_eq!(pacsave.kind, PacFileKind::Pacsave);
        assert!(!pacsave.live_exists);
        assert!(pacsave.diff_text.as_deref().unwrap().contains("+legacy = true"));

        // If running as non-root, verify root-only subdir & file behavior explicitly
        // (UID 0 with CAP_DAC_OVERRIDE legitimately bypasses `0o000` permissions).
        if unsafe { libc::geteuid() } != 0 {
            assert!(!rels.iter().any(|r| r.contains("inner")));
            assert!(report.skipped_unreadable_dirs >= 1);
            let secret = report
                .entries
                .iter()
                .find(|e| e.relative_pac_path == "secret_app.conf.pacnew")
                .unwrap();
            assert!(secret.requires_root_read);
            assert!(secret.diff_text.is_none());
        }

        // Bounded entry count limits runaway directories cleanly
        let limited = scan_pac_files_in_with_limits(&etc_dir, 4, 2);
        assert!(limited.truncated_by_limit);
        assert!(limited.scanned_entries <= 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pacnew_validation_backups_and_polkit_args_enforce_containment() {
        let tmp = unique_tmp_dir("pac-resolve");
        let etc_dir = tmp.join("etc");
        let bak_dir = tmp.join("backups");
        let outside = tmp.join("outside");
        fs::create_dir_all(&etc_dir).unwrap();
        fs::create_dir_all(&bak_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let live = etc_dir.join("mkinitcpio.conf");
        let pacnew = etc_dir.join("mkinitcpio.conf.pacnew");
        let pacsave = etc_dir.join("obsolete.conf.pacsave");
        fs::write(&live, "HOOKS=(base udev)\n").unwrap();
        fs::write(&pacnew, "HOOKS=(base systemd)\n").unwrap();
        fs::write(&pacsave, "old=1\n").unwrap();

        // Prepare apply creates backups for BOTH live and .pacnew and builds valid pkexec args
        let (apply_baks, apply_args) = prepare_pacnew_apply_in(&etc_dir, &bak_dir, &pacnew).unwrap();
        assert_eq!(apply_baks.len(), 2);
        assert!(apply_baks.iter().all(|b| b.backup_path.is_file()));
        assert_eq!(apply_args.last().map(String::as_str), Some(live.to_str().unwrap()));

        // Prepare remove creates backup for .pacsave and builds direct `rm -f -- <path>`
        let (rm_bak, rm_args) = prepare_pac_remove_in(&etc_dir, &bak_dir, &pacsave).unwrap();
        assert!(rm_bak.backup_path.is_file());
        assert_eq!(rm_args[0], "rm");
        assert_eq!(rm_args[3], pacsave.to_string_lossy());

        // Reject paths outside /etc, `..` traversal, symlinks, non-pac files, and shadow/sudoers
        let outside_pac = outside.join("foo.conf.pacnew");
        fs::write(&outside_pac, "x\n").unwrap();
        assert!(matches!(
            validate_etc_pac_path(&etc_dir, &outside_pac, None),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let traversal = etc_dir.join("../outside/foo.conf.pacnew");
        assert!(matches!(
            validate_etc_pac_path(&etc_dir, &traversal, None),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let symlink_pac = etc_dir.join("sym.conf.pacnew");
        std::os::unix::fs::symlink(&outside_pac, &symlink_pac).unwrap();
        assert!(matches!(
            validate_etc_pac_path(&etc_dir, &symlink_pac, None),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        let shadow_pac = etc_dir.join("shadow.pacnew");
        fs::write(&shadow_pac, "root::0:0:::::\n").unwrap();
        assert!(matches!(
            build_apply_pacnew_polkit_args(&etc_dir, &shadow_pac),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // `.pacsave` cannot be invoked with `apply_pacnew`
        assert!(matches!(
            build_apply_pacnew_polkit_args(&etc_dir, &pacsave),
            Err(SystemOpsError::Validation(_))
        ));

        // Verify stored config backup reader & deleter containment
        let listed = list_all_config_backups_in(&bak_dir, 20);
        assert_eq!(listed.len(), 3);
        let content = read_stored_config_backup_in(&bak_dir, &listed[0].backup_path).unwrap();
        assert!(!content.is_empty());
        assert!(read_stored_config_backup_in(&bak_dir, &outside_pac).is_err());
        delete_stored_config_backup_in(&bak_dir, &rm_bak.backup_path).unwrap();
        assert!(!rm_bak.backup_path.exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_proc_modules_and_validates_dropins_with_safety_blocklist() {
        let sample_proc = "\
sch_ingress 20480 1 - Live 0x0000000000000000
inet_diag 20480 2 tcp_diag,udp_diag, Live 0x0000000000000000
nvme_core 245760 2 nvme, Loading 0x0000000000000000
bad_mod 16384 0 - Unloading 0x0000000000000000
";
        let mods = parse_proc_modules(sample_proc);
        assert_eq!(mods.len(), 4);
        assert_eq!(mods[0].name, "sch_ingress");
        assert_eq!(mods[0].memory_bytes, 20480);
        assert_eq!(mods[0].refcount, 1);
        assert!(mods[0].holders.is_empty());
        assert_eq!(mods[0].state, KernelModuleState::Live);

        assert_eq!(mods[1].holders, vec!["tcp_diag", "udp_diag"]);
        assert_eq!(mods[2].state, KernelModuleState::Loading);
        assert_eq!(mods[3].state, KernelModuleState::Unloading);

        // Strict `^[a-zA-Z0-9_-]{1,64}$` validation
        assert!(validate_kernel_module_name("tcp_bbr").is_ok());
        assert!(validate_kernel_module_name("snd-hda-intel").is_ok());
        assert!(validate_kernel_module_name("").is_err());
        assert!(validate_kernel_module_name(&"a".repeat(65)).is_err());
        assert!(validate_kernel_module_name("bad module").is_err());
        assert!(validate_kernel_module_name("bad;rm").is_err());
        assert!(validate_kernel_module_name("foo/bar").is_err());

        // Safety blocklist rejects critical boot/storage/input modules (including `-` vs `_`)
        for critical in [
            "ext4",
            "btrfs",
            "xfs",
            "vfat",
            "nvme",
            "nvme_core",
            "nvme-core",
            "ahci",
            "sd_mod",
            "sd-mod",
            "dm_mod",
            "usbcore",
            "xhci_hcd",
            "hid",
            "usbhid",
            "evdev",
            "atkbd",
        ] {
            assert!(
                is_critical_protected_module(critical),
                "{critical} must be protected"
            );
            assert!(matches!(
                validate_blacklist_module_name(critical),
                Err(SystemOpsError::PermissionDenied(_))
            ));
        }
        assert!(validate_blacklist_module_name("pcspkr").is_ok());

        // Drop-in rendering and round-trip parsing
        let autoload_rendered =
            render_modules_load_conf(&["ntsync".into(), "tcp_bbr".into(), "ntsync".into()])
                .unwrap();
        assert_eq!(
            parse_modules_load_conf(&autoload_rendered),
            vec!["ntsync", "tcp_bbr"]
        );

        let blacklist_rendered =
            render_modprobe_blacklist_conf(&["pcspkr".into(), "iTCO_wdt".into()]).unwrap();
        assert!(blacklist_rendered.contains("blacklist pcspkr\n"));
        assert!(blacklist_rendered.contains("blacklist iTCO_wdt\n"));
        assert_eq!(
            parse_modprobe_blacklist_conf(&blacklist_rendered),
            vec!["pcspkr", "iTCO_wdt"]
        );

        // Critical module inside render_modprobe_blacklist_conf fails cleanly
        assert!(matches!(
            render_modprobe_blacklist_conf(&["pcspkr".into(), "nvme_core".into()]),
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // Probe from temp fixtures + Polkit arg builders
        let tmp = unique_tmp_dir("kmod-probe");
        let proc_f = tmp.join("modules");
        let load_f = tmp.join("99-niridesk-studio.conf");
        let bl_f = tmp.join("99-niridesk-blacklist.conf");
        fs::write(&proc_f, sample_proc).unwrap();
        fs::write(&load_f, &autoload_rendered).unwrap();
        fs::write(&bl_f, &blacklist_rendered).unwrap();

        let snap = probe_kernel_modules_in(&proc_f, &load_f, &bl_f);
        assert_eq!(snap.loaded.len(), 4);
        assert_eq!(snap.autoload_configured, vec!["ntsync", "tcp_bbr"]);
        assert_eq!(snap.blacklisted_configured, vec!["pcspkr", "iTCO_wdt"]);

        let staged = write_staged_polkit_file(blacklist_rendered.as_bytes()).unwrap();
        let ml_args = build_modules_load_polkit_args(&staged.file_path).unwrap();
        assert_eq!(ml_args[0], "install");
        assert_eq!(ml_args[3], MODULES_LOAD_STUDIO_PATH);
        let bl_args = build_modprobe_blacklist_polkit_args(&staged.file_path).unwrap();
        assert_eq!(bl_args[0], "install");
        assert_eq!(bl_args[3], MODPROBE_BLACKLIST_STUDIO_PATH);

        let _ = fs::remove_dir_all(&tmp);
    }
}
