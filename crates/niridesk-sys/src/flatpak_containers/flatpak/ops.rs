//! Async runtime probes, sandbox override mutations, detached launch, update, and uninstall
//! operations for Flatpak applications.
//!
//! - **Owns**: `probe_flatpak_apps`, `probe_flatpak_permissions`, `set_flatpak_permission`,
//!   `reset_flatpak_overrides`, `launch_flatpak_app`, `update_all_flatpaks`, and
//!   `uninstall_flatpak_app`.
//! - **Does NOT own**: Pure data structures (`types.rs`) or keyfile/CLI parsing (`parse.rs`).
//! - **Safety & degradation boundaries**: All subprocesses execute via `run_cmd_captured` with
//!   explicit timeouts and `kill_on_drop(true)`; missing `flatpak` degrades cleanly; system-scope
//!   Polkit cancellations map to `SystemOpsError::PermissionDenied`.

use std::env;

use crate::system_ops::{SystemOpsError, command_in_path};

use super::super::common::{
    CapturedOutput, FLATPAK_MUTATE_TIMEOUT, OVERRIDE_TIMEOUT, PROBE_TIMEOUT,
    executable_in_search_path, is_polkit_auth_denial, run_cmd_captured, sanitize_terminal_text,
    spawn_detached_with_reaper, user_systemd_is_active, validate_flatpak_app_id,
};
use super::parse::{
    build_flatpak_launch_spec, build_flatpak_override_args, parse_flatpak_list_output,
    parse_flatpak_permissions,
};
use super::types::{FlatpakAppsReport, FlatpakPermission, FlatpakPermissions, FlatpakScope};

fn require_flatpak_in_path() -> Result<(), SystemOpsError> {
    if !command_in_path("flatpak") {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    Ok(())
}

fn check_flatpak_error(
    out: &CapturedOutput,
    fallback_msg: String,
    map_polkit: bool,
) -> Result<(), SystemOpsError> {
    if out.success {
        return Ok(());
    }
    let detail = sanitize_terminal_text(&out.stderr).trim().to_string();
    if map_polkit && is_polkit_auth_denial(out.code, &detail) {
        return Err(SystemOpsError::PermissionDenied(
            "Flatpak system authorization cancelled or denied".into(),
        ));
    }
    Err(SystemOpsError::CommandFailed(if detail.is_empty() {
        fallback_msg
    } else {
        detail
    }))
}

/// Probe all installed user & system Flatpak applications.
/// Returns `flatpak_installed: false` cleanly when `flatpak` is not present.
pub async fn probe_flatpak_apps() -> FlatpakAppsReport {
    if !command_in_path("flatpak") {
        return FlatpakAppsReport::default();
    }

    let args = vec![
        "list".to_string(),
        "--app".to_string(),
        "--columns=application,name,version,branch,origin,installation,size".to_string(),
    ];
    match run_cmd_captured("flatpak", &args, PROBE_TIMEOUT, "flatpak list").await {
        Ok(out) if out.success => FlatpakAppsReport {
            flatpak_installed: true,
            apps: parse_flatpak_list_output(&out.stdout),
            error: None,
        },
        Ok(out) => {
            let err = sanitize_terminal_text(&out.stderr).trim().to_string();
            FlatpakAppsReport {
                flatpak_installed: true,
                apps: Vec::new(),
                error: Some(if err.is_empty() {
                    format!("flatpak list exited with status {}", out.code)
                } else {
                    err
                }),
            }
        }
        Err(err) => FlatpakAppsReport {
            flatpak_installed: true,
            apps: Vec::new(),
            error: Some(err.to_string()),
        },
    }
}

/// Probe structured sandbox permissions and per-user overrides for an installed Flatpak app.
pub async fn probe_flatpak_permissions(app_id: &str) -> Result<FlatpakPermissions, SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?.to_string();
    require_flatpak_in_path()?;

    let info_args = vec![
        "info".to_string(),
        "--show-permissions".to_string(),
        clean_id.clone(),
    ];
    let ovr_args = vec![
        "override".to_string(),
        "--user".to_string(),
        "--show".to_string(),
        clean_id.clone(),
    ];

    let (info_res, ovr_res) = tokio::join!(
        run_cmd_captured("flatpak", &info_args, PROBE_TIMEOUT, "flatpak info"),
        run_cmd_captured(
            "flatpak",
            &ovr_args,
            PROBE_TIMEOUT,
            "flatpak override --show",
        ),
    );

    let info_out = info_res?;
    check_flatpak_error(
        &info_out,
        format!("flatpak info --show-permissions failed for {clean_id}"),
        false,
    )?;

    let ovr_text = match ovr_res {
        Ok(o) if o.success => o.stdout,
        _ => String::new(),
    };

    Ok(parse_flatpak_permissions(
        &clean_id,
        &info_out.stdout,
        &ovr_text,
    ))
}

/// Apply a single per-user Flatpak sandbox override (`flatpak override --user ...`, no sudo).
pub async fn set_flatpak_permission(
    app_id: &str,
    perm: FlatpakPermission,
    allow: bool,
) -> Result<(), SystemOpsError> {
    let args = build_flatpak_override_args(app_id, perm, allow)?;
    require_flatpak_in_path()?;

    let out = run_cmd_captured("flatpak", &args, OVERRIDE_TIMEOUT, "flatpak override").await?;
    check_flatpak_error(
        &out,
        format!("flatpak override exited with status {}", out.code),
        false,
    )
}

/// Reset all per-user sandbox overrides for `app_id` (`flatpak override --user --reset <app_id>`).
pub async fn reset_flatpak_overrides(app_id: &str) -> Result<(), SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    require_flatpak_in_path()?;

    let args = vec![
        "override".to_string(),
        "--user".to_string(),
        "--reset".to_string(),
        clean_id.to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        OVERRIDE_TIMEOUT,
        "flatpak override --reset",
    )
    .await?;
    check_flatpak_error(
        &out,
        format!("flatpak override --reset exited with status {}", out.code),
        false,
    )
}

/// Launch a Flatpak application detached inside `app.slice` (with direct `flatpak run` fallback).
pub fn launch_flatpak_app(app_id: &str) -> Result<u32, SystemOpsError> {
    let env_path = env::var_os("PATH");
    if !executable_in_search_path("flatpak", env_path.as_deref()) {
        return Err(SystemOpsError::CommandFailed(
            "flatpak binary is not installed".into(),
        ));
    }
    let spec = build_flatpak_launch_spec(app_id, env_path.as_deref(), user_systemd_is_active())?;
    spawn_detached_with_reaper(&spec)
}

/// Update all installed Flatpak apps and runtimes (`flatpak update -y --noninteractive`).
pub async fn update_all_flatpaks() -> Result<String, SystemOpsError> {
    require_flatpak_in_path()?;
    let args = vec![
        "update".to_string(),
        "-y".to_string(),
        "--noninteractive".to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        FLATPAK_MUTATE_TIMEOUT,
        "flatpak update",
    )
    .await?;
    check_flatpak_error(
        &out,
        format!("flatpak update exited with status {}", out.code),
        true,
    )?;
    let summary = sanitize_terminal_text(&out.stdout)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .unwrap_or_else(|| "Nothing to do.".to_string());
    Ok(summary)
}

/// Uninstall an installed Flatpak application in its owning scope (`--user` or `--system`).
pub async fn uninstall_flatpak_app(
    app_id: &str,
    scope: FlatpakScope,
) -> Result<(), SystemOpsError> {
    let clean_id = validate_flatpak_app_id(app_id)?;
    require_flatpak_in_path()?;
    let args = vec![
        "uninstall".to_string(),
        scope.as_flag().to_string(),
        "-y".to_string(),
        "--noninteractive".to_string(),
        clean_id.to_string(),
    ];
    let out = run_cmd_captured(
        "flatpak",
        &args,
        FLATPAK_MUTATE_TIMEOUT,
        "flatpak uninstall",
    )
    .await?;
    check_flatpak_error(
        &out,
        format!("flatpak uninstall exited with status {}", out.code),
        true,
    )
}
