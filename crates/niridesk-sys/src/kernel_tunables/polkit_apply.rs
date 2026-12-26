//! Symlink-guarded Polkit elevation scripts and async apply helpers for `kernel_tunables`.

use std::path::Path;

use super::render_and_patch::{
    patch_pacman_conf_options, render_sysctl_studio_conf, render_thp_tmpfiles_conf,
    validate_pacman_parallel_downloads, validate_vm_tunables,
};
use super::{PACMAN_CONF_PATH, SYSCTL_STUDIO_PATH, THP_TMPFILES_PATH};
use crate::db::state_root_dir;
use crate::system_ops::{
    SystemOpsError, create_config_backup_bytes, ensure_command_available, run_pkexec_args,
    validate_ini_or_conf_text, validate_staged_polkit_file, write_staged_polkit_file,
};

// Roll back to prior file content (or remove newly created file) if live apply fails so broken
// sysctl / tmpfiles configs never persist across reboot. Refuse symlink targets and use `umask 077`
// for temporary backups.
pub(super) const THP_APPLY_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if ! systemd-tmpfiles --create \"$2\"; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  exit 1; \
fi";
pub(super) const SYSCTL_APPLY_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if ! sysctl --load=\"$2\"; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  exit 1; \
fi";

/// Build validated `pkexec` argv for writing & activating `THP_TMPFILES_PATH`.
pub fn build_thp_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        THP_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-thp-apply".to_string(),
        staged_path.to_string_lossy().into_owned(),
        THP_TMPFILES_PATH.to_string(),
    ])
}

/// Build validated `pkexec` argv for installing `SYSCTL_STUDIO_PATH` and running `sysctl --load`.
pub fn build_sysctl_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        SYSCTL_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-sysctl-apply".to_string(),
        staged_path.to_string_lossy().into_owned(),
        SYSCTL_STUDIO_PATH.to_string(),
    ])
}

/// Build validated `pkexec` argv for atomically installing `/etc/pacman.conf` (no shell).
pub fn build_pacman_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        PACMAN_CONF_PATH.to_string(),
    ])
}

fn backup_existing_etc_file_if_readable(target: &Path, spec_id: &str) -> Result<(), SystemOpsError> {
    if let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(target, 512 * 1024, true) {
        let backups_root = state_root_dir().join("config-backups");
        let _ = create_config_backup_bytes(&backups_root, spec_id, &bytes)?;
    }
    Ok(())
}

/// Apply Transparent Huge Pages policy (`"madvise" | "always" | "never"`), backing up any existing
/// `/etc/tmpfiles.d/99-niridesk-thp-madvise.conf` and activating immediately via Polkit.
pub async fn apply_thp_mode_via_polkit(mode: &str) -> Result<(), SystemOpsError> {
    let rendered = render_thp_tmpfiles_conf(mode)?;
    if !ensure_command_available("install") || !ensure_command_available("systemd-tmpfiles") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemd-tmpfiles is unavailable".into(),
        ));
    }
    backup_existing_etc_file_if_readable(Path::new(THP_TMPFILES_PATH), "etc.thp_madvise")?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_thp_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

/// Persist and live-apply `vm.swappiness`, `vm.max_map_count`, and `vm.vfs_cache_pressure` via Polkit.
pub async fn apply_vm_tunables_via_polkit(
    swappiness: u32,
    max_map_count: u64,
    vfs_cache_pressure: u32,
) -> Result<(), SystemOpsError> {
    validate_vm_tunables(swappiness, max_map_count, vfs_cache_pressure)?;
    if !ensure_command_available("install") || !ensure_command_available("sysctl") {
        return Err(SystemOpsError::CommandFailed(
            "install or sysctl is unavailable".into(),
        ));
    }
    let rendered = render_sysctl_studio_conf(swappiness, max_map_count, vfs_cache_pressure);
    backup_existing_etc_file_if_readable(Path::new(SYSCTL_STUDIO_PATH), "etc.sysctl_studio")?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_sysctl_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

/// Patch `ParallelDownloads` and `Color` in `/etc/pacman.conf` while saving a local backup first.
pub async fn apply_pacman_options_via_polkit(
    parallel_downloads: u32,
    color: bool,
) -> Result<(), SystemOpsError> {
    validate_pacman_parallel_downloads(parallel_downloads)?;
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed("install is unavailable".into()));
    }
    let pacman_path = Path::new(PACMAN_CONF_PATH);
    let existing = crate::fs_safe::read_string_bounded_strict(pacman_path, 512 * 1024, true)?;
    let patched = patch_pacman_conf_options(&existing, parallel_downloads, color);
    validate_ini_or_conf_text(&patched)?;

    let backups_root = state_root_dir().join("config-backups");
    create_config_backup_bytes(&backups_root, "etc.pacman", existing.as_bytes())?;

    let staged = write_staged_polkit_file(patched.as_bytes())?;
    let args = build_pacman_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}
