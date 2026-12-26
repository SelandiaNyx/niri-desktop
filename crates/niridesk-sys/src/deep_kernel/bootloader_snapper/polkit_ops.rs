//! Privileged Polkit operations for switching default boot kernels (`GRUB` / `systemd-boot`)
//! and creating numbered Btrfs Snapper snapshots.
//!
//! # Responsibilities
//! - Validates kernel entry IDs, Snapper config names, and snapshot descriptions.
//! - Refuses symlinked `/etc/default/grub` and `/boot/grub/grub.cfg` before mutating GRUB config.
//! - Reads `/etc/default/grub` strictly via `fs_safe::read_string_bounded_strict` (rejecting
//!   symlinks and oversized files) and stages replacement GRUB config via `mktemp`.
//!
//! # Safety & Invariants
//! - Never executes a shell for `bootctl` or `snapper`.
//! - `GRUB_DEFAULT_PKEXEC_SCRIPT` installs the exit trap immediately and rolls back
//!   `/etc/default/grub` if `grub-mkconfig` fails.

use std::path::Path;

use super::grub_patch::{is_bidi_or_control, patch_grub_default_line, patch_grub_key_line};
use super::probe::{
    BootloaderKind, MAX_BOOT_CONFIG_BYTES, parse_grub_var, probe_boot_and_kernels,
};
use crate::deep_kernel::{
    ETC_DEFAULT_GRUB_PATH, backup_etc_file_if_readable, run_pkexec_sync, sanitize_error_token,
};
use crate::fs_safe::read_string_bounded_strict;
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};

pub(super) const GRUB_DEFAULT_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; newcfg=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; if [ -n \"$newcfg\" ]; then rm -f -- \"$newcfg\"; fi; }; \
trap cleanup EXIT; \
if [ -L /etc/default/grub ] || [ -L /boot/grub/grub.cfg ]; then echo \"refusing symlink GRUB config\" >&2; exit 1; fi; \
if [ -f /etc/default/grub ]; then orig=$(mktemp); cp -p /etc/default/grub \"$orig\"; fi; \
newcfg=$(mktemp /boot/grub/grub.cfg.niridesk.XXXXXX); \
install -Dm0644 \"$1\" /etc/default/grub; \
if ! (grub-mkconfig -o \"$newcfg\" && [ -s \"$newcfg\" ] && [ ! -L \"$newcfg\" ] && mv -f \"$newcfg\" /boot/grub/grub.cfg); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/default/grub; fi; \
  exit 1; \
fi";

fn validate_kernel_id(kernel_id: &str) -> Result<String, SystemOpsError> {
    let clean = kernel_id.trim();
    if clean.is_empty()
        || clean.len() > 128
        || clean.starts_with('-')
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid kernel entry identifier '{}'",
            sanitize_error_token(clean, 64)
        )));
    }
    Ok(clean.to_string())
}

/// Set the default boot kernel entry via Polkit (`grub-mkconfig` for GRUB or `bootctl set-default`
/// for `systemd-boot`), creating a backup of `/etc/default/grub` before mutating GRUB config.
pub fn set_default_kernel_via_polkit(kernel_id: &str) -> Result<(), SystemOpsError> {
    let clean_id = validate_kernel_id(kernel_id)?;
    let boot = probe_boot_and_kernels();
    if !boot.installed_kernels.is_empty()
        && clean_id != "0"
        && !boot
            .installed_kernels
            .iter()
            .any(|k| k.id == clean_id || k.id == format!("vmlinuz-{clean_id}"))
    {
        return Err(SystemOpsError::Validation(format!(
            "kernel '{clean_id}' was not found among installed kernels"
        )));
    }

    match boot.bootloader {
        BootloaderKind::SystemdBoot => {
            if !ensure_command_available("bootctl") {
                return Err(SystemOpsError::CommandFailed(
                    "bootctl is unavailable to set systemd-boot default entry".into(),
                ));
            }
            if clean_id.starts_with("vmlinuz-") {
                return Err(SystemOpsError::Validation(format!(
                    "'{clean_id}' is a kernel filename, not a readable systemd-boot loader entry ID (run with readable /boot/loader/entries or use bootctl set-default <entry.conf>)"
                )));
            }
            let args = vec![
                "bootctl".to_string(),
                "set-default".to_string(),
                clean_id,
            ];
            let _ = run_pkexec_sync(&args)?;
            Ok(())
        }
        BootloaderKind::Grub => {
            if !ensure_command_available("grub-mkconfig") || !ensure_command_available("install") {
                return Err(SystemOpsError::CommandFailed(
                    "grub-mkconfig or install is unavailable".into(),
                ));
            }
            let grub_path = Path::new(ETC_DEFAULT_GRUB_PATH);
            let existing = read_string_bounded_strict(grub_path, MAX_BOOT_CONFIG_BYTES, true)?;
            let distributor = parse_grub_var(&existing, "GRUB_DISTRIBUTOR")
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| "Arch".to_string());
            let distro_label = if distributor.ends_with("Linux") {
                distributor
            } else {
                format!("{distributor} Linux")
            };
            let disable_submenu = parse_grub_var(&existing, "GRUB_DISABLE_SUBMENU")
                .is_some_and(|v| matches!(v.as_str(), "y" | "yes" | "true" | "1"));

            let target_value = if clean_id == "0" {
                "0".to_string()
            } else {
                let pkg = clean_id.strip_prefix("vmlinuz-").unwrap_or(&clean_id);
                if disable_submenu {
                    format!("{distro_label}, with Linux {pkg}")
                } else {
                    format!("Advanced options for {distro_label}>{distro_label}, with Linux {pkg}")
                }
            };

            let mut patched = patch_grub_default_line(&existing, &target_value);
            // Force `GRUB_SAVEDEFAULT=false` when overriding `GRUB_DEFAULT` so Btrfs `/boot`
            // installations never fail with GRUB `sparse file not allowed` trying to write grubenv.
            patched = patch_grub_key_line(&patched, "GRUB_SAVEDEFAULT", "false");
            validate_ini_or_conf_text(&patched)?;

            backup_etc_file_if_readable(grub_path, "etc.grub")?;
            let staged = write_staged_polkit_file(patched.as_bytes())?;
            validate_staged_polkit_file(&staged.file_path)?;

            let args = vec![
                "/usr/bin/sh".to_string(),
                "-euc".to_string(),
                GRUB_DEFAULT_PKEXEC_SCRIPT.to_string(),
                "niridesk-grub-default".to_string(),
                staged.file_path.to_string_lossy().into_owned(),
            ];
            let _ = run_pkexec_sync(&args)?;
            Ok(())
        }
        BootloaderKind::Unknown => Err(SystemOpsError::CommandFailed(
            "could not detect GRUB or systemd-boot on this system".into(),
        )),
    }
}

pub(super) fn is_valid_snapper_config_name(config: &str) -> bool {
    !config.is_empty()
        && config.len() <= 64
        && !config.starts_with('-')
        && config
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Build validated `pkexec` argv for creating a numbered Snapper snapshot without invoking a shell.
pub fn build_snapper_create_polkit_args(
    config: &str,
    description: &str,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_cfg = config.trim();
    if !is_valid_snapper_config_name(clean_cfg) {
        return Err(SystemOpsError::Validation(format!(
            "invalid snapper config name '{}' (expected [a-zA-Z0-9_-])",
            sanitize_error_token(clean_cfg, 64)
        )));
    }
    let clean_desc = description.trim();
    if clean_desc.is_empty()
        || clean_desc.len() > 800
        || clean_desc.chars().count() > 200
        || clean_desc.chars().any(is_bidi_or_control)
    {
        return Err(SystemOpsError::Validation(
            "snapper snapshot description must be 1..=200 chars without control or bidi characters"
                .into(),
        ));
    }
    Ok(vec![
        "snapper".to_string(),
        "-c".to_string(),
        clean_cfg.to_string(),
        "create".to_string(),
        "--print-number".to_string(),
        "--description".to_string(),
        clean_desc.to_string(),
    ])
}

/// Create a Btrfs Snapper snapshot via Polkit and return the newly allocated snapshot number.
pub fn create_snapper_snapshot_via_polkit(
    config: &str,
    description: &str,
) -> Result<String, SystemOpsError> {
    if !ensure_command_available("snapper") {
        return Err(SystemOpsError::CommandFailed(
            "snapper is not installed on this system".into(),
        ));
    }
    let args = build_snapper_create_polkit_args(config, description)?;
    let num = run_pkexec_sync(&args)?;
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit()) {
        return Err(SystemOpsError::CommandFailed(format!(
            "unexpected snapper snapshot number output: '{}'",
            sanitize_error_token(&num, 64)
        )));
    }
    Ok(num)
}
