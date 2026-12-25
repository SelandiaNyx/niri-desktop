//! Polkit hot-switching scripts, argument validation, and sysfs transition polling for `sched_ext`.
//!
//! # Responsibilities
//! - Builds validated `pkexec` command vectors for `scx.service` and `scx_loader.service`
//!   with automatic config backup and service rollback on restart failure.
//! - Polls `/sys/kernel/sched_ext/{state,root/ops}` until the target BPF scheduler attaches
//!   or detaches.
//!
//! # Non-Responsibilities
//! - Does NOT define scheduler metadata (`model.rs`), probe installed binaries (`probe.rs`), or
//!   parse/render configuration text (`render.rs`).
//!
//! # Safety & Invariants
//! - Only allowlisted systemd unit names (`scx.service`, `scx_loader.service`) are accepted.
//! - Existing `/etc` files are read via `fs_safe::read_string_bounded_strict` (256 KiB cap) and
//!   backed up before staging; staged file paths pass `validate_staged_polkit_file`.
//! - Shell helpers receive file paths and unit names solely as positional arguments (`$1`, `$2`).

use std::path::Path;
use std::time::{Duration, Instant};

use crate::deep_kernel::{
    ETC_DEFAULT_SCX_PATH, ETC_SCX_LOADER_CONFIG_PATH, SCX_ROOT_DIR, backup_etc_file_if_readable,
    is_executable_file, read_trimmed_file, run_command_timeout, run_pkexec_sync,
};
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_staged_polkit_file, write_staged_polkit_file,
};

use super::model::ScxSchedulerChoice;
use super::probe::{parse_scx_active_choice, resolve_scx_service_unit};
use super::render::{render_etc_default_scx, render_scx_loader_toml};

const SCX_LOADER_SWITCH_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f /etc/scx_loader/config.toml ]; then orig=$(mktemp); cp -p /etc/scx_loader/config.toml \"$orig\"; fi; \
was_en=0; if systemctl is-enabled --quiet scx_loader.service 2>/dev/null; then was_en=1; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" /etc/scx_loader/config.toml; \
if ! systemctl enable --now scx_loader.service || ! systemctl restart scx_loader.service; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/scx_loader/config.toml; else rm -f /etc/scx_loader/config.toml; fi; \
  if [ \"$was_en\" -eq 0 ]; then systemctl disable --now scx_loader.service 2>/dev/null || true; fi; \
  exit 1; \
fi";
const SCX_SWITCH_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f /etc/default/scx ]; then orig=$(mktemp); cp -p /etc/default/scx \"$orig\"; fi; \
was_en=0; if systemctl is-enabled --quiet \"$2\" 2>/dev/null; then was_en=1; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" /etc/default/scx; \
if ! (systemctl enable \"$2\" && systemctl restart \"$2\"); then \
  if [ \"$was_en\" -eq 0 ]; then systemctl disable \"$2\" >/dev/null 2>&1 || true; fi; \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" /etc/default/scx; else rm -f /etc/default/scx; fi; \
  exit 1; \
fi";

/// Build validated `pkexec` argv for switching the live `sched_ext` scheduler or reverting to EEVDF.
pub fn build_scx_switch_polkit_args(
    staged_scx_path: Option<&Path>,
    choice: ScxSchedulerChoice,
    service_unit: &str,
) -> Result<Vec<String>, SystemOpsError> {
    if !matches!(service_unit, "scx.service" | "scx_loader.service") {
        return Err(SystemOpsError::Validation(format!(
            "unsupported scx service unit '{service_unit}'"
        )));
    }
    if choice == ScxSchedulerChoice::DefaultEevdf {
        return Ok(vec![
            "systemctl".to_string(),
            "disable".to_string(),
            "--now".to_string(),
            service_unit.to_string(),
        ]);
    }

    let staged = staged_scx_path.ok_or_else(|| {
        SystemOpsError::Validation("staged scx configuration file path is required".into())
    })?;
    validate_staged_polkit_file(staged)?;
    if service_unit == "scx_loader.service" {
        return Ok(vec![
            "/usr/bin/sh".to_string(),
            "-euc".to_string(),
            SCX_LOADER_SWITCH_PKEXEC_SCRIPT.to_string(),
            "niridesk-scx-loader-switch".to_string(),
            staged.to_string_lossy().into_owned(),
        ]);
    }
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        SCX_SWITCH_PKEXEC_SCRIPT.to_string(),
        "niridesk-scx-switch".to_string(),
        staged.to_string_lossy().into_owned(),
        service_unit.to_string(),
    ])
}

/// Poll `/sys/kernel/sched_ext/{state,root/ops}` until `choice` is attached (or detached for
/// `DefaultEevdf`) because `scx.service` uses `Type=simple` and `systemctl restart` returns
/// immediately while BPF schedulers like `scx_lavd` take ~1–2s to verify and attach.
pub fn wait_for_scx_transition_in(
    scx_root: &Path,
    choice: ScxSchedulerChoice,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let state = read_trimmed_file(&scx_root.join("state")).unwrap_or_default();
        let active_ops = read_trimmed_file(&scx_root.join("root/ops"));
        let reached = match choice {
            ScxSchedulerChoice::DefaultEevdf => state != "enabled",
            target => {
                state == "enabled"
                    && active_ops
                        .as_deref()
                        .map(parse_scx_active_choice)
                        == Some(target)
            }
        };
        if reached {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Switch the live Linux scheduler between built-in EEVDF and `scx_*` BPF schedulers via Polkit.
pub fn switch_scx_scheduler_via_polkit(choice: ScxSchedulerChoice) -> Result<(), SystemOpsError> {
    if !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable".into(),
        ));
    }
    let service_unit = resolve_scx_service_unit();

    if let Some(bin) = choice.binary_name() {
        if !Path::new(SCX_ROOT_DIR).exists() {
            return Err(SystemOpsError::CommandFailed(
                "kernel does not expose /sys/kernel/sched_ext".into(),
            ));
        }
        let bin_path = Path::new("/usr/bin").join(bin);
        if !is_executable_file(&bin_path) {
            return Err(SystemOpsError::CommandFailed(format!(
                "scheduler binary {} is not installed (install scx-scheds)",
                bin_path.display()
            )));
        }
        if !ensure_command_available("install") {
            return Err(SystemOpsError::CommandFailed(
                "install binary is unavailable".into(),
            ));
        }

        let (staged, args) = if service_unit == "scx_loader.service" {
            let loader_path = Path::new(ETC_SCX_LOADER_CONFIG_PATH);
            let existing =
                crate::fs_safe::read_string_bounded_strict(loader_path, 256 * 1024, false)
                    .unwrap_or_else(|_| {
                        "# Configuration for scx_loader.service\ndefault_mode = \"Auto\"\n"
                            .to_string()
                    });
            let rendered = render_scx_loader_toml(&existing, choice);
            backup_etc_file_if_readable(loader_path, "etc.scx_loader")?;
            let staged = write_staged_polkit_file(rendered.as_bytes())?;
            let args = build_scx_switch_polkit_args(Some(&staged.file_path), choice, service_unit)?;
            (staged, args)
        } else {
            let scx_conf_path = Path::new(ETC_DEFAULT_SCX_PATH);
            let existing =
                crate::fs_safe::read_string_bounded_strict(scx_conf_path, 256 * 1024, false)
                    .unwrap_or_else(|_| "# Configuration for scx.service\n".to_string());
            let rendered = render_etc_default_scx(&existing, choice);
            backup_etc_file_if_readable(scx_conf_path, "etc.scx")?;
            let staged = write_staged_polkit_file(rendered.as_bytes())?;
            let args = build_scx_switch_polkit_args(Some(&staged.file_path), choice, service_unit)?;
            (staged, args)
        };
        let _ = run_pkexec_sync(&args)?;
        drop(staged);

        if !wait_for_scx_transition_in(Path::new(SCX_ROOT_DIR), choice, Duration::from_secs(6)) {
            let active = run_command_timeout(
                "systemctl",
                &["is-active", service_unit],
                Duration::from_secs(2),
            )
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".to_string());
            return Err(SystemOpsError::CommandFailed(format!(
                "{bin} did not attach to /sys/kernel/sched_ext within 6s ({service_unit} status: {active})"
            )));
        }
    } else {
        let args = build_scx_switch_polkit_args(None, choice, service_unit)?;
        let _ = run_pkexec_sync(&args)?;
        let _ = wait_for_scx_transition_in(Path::new(SCX_ROOT_DIR), choice, Duration::from_secs(4));
    }

    Ok(())
}
