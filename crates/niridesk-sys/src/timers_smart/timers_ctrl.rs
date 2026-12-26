//! Runtime discovery and user/Polkit control for systemd `.timer` scheduled tasks.
//!
//! - **Owns**: Concurrent `systemctl list-timers` / `list-units` / `list-unit-files` enumeration,
//!   validated `enable --now` / `disable --now` / `start` invocation builders, and execution via
//!   `crate::polkit::run_command_output_bounded_async` (user scope) or
//!   `crate::polkit::run_pkexec_strict_async` (system scope).
//! - **Does NOT own**: Pure JSON/text parsing and unit validators (`timers_parse.rs`), `.service`
//!   management (`systemd_ctrl.rs`), or SMART/fstab probing (`smart_nvme.rs`, `fstab.rs`).
//! - **Safety & degradation boundaries**: Protected critical system timers reject `disable`;
//!   missing `systemctl` or `pkexec` returns empty lists (probes) or typed errors (mutations).

use std::collections::{HashMap, HashSet};

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async};
use crate::system_ops::SystemOpsError;
use crate::systemd_ctrl::{list_systemd_unit_enablement, lookup_unit_enablement};

use super::timers_parse::{
    SystemdTimerInfo, TimerScope, default_activates_for_timer, is_protected_critical_system_timer,
    is_valid_timer_or_service_unit, is_valid_timer_unit, parse_timer_units_state_json,
    parse_timers_json, parse_timers_text,
};
use super::{
    POLKIT_CONTROL_TIMEOUT, SUBPROCESS_PROBE_TIMEOUT, USER_CONTROL_TIMEOUT, command_in_path,
    current_unix_usec,
};

/// Per-pipe stdout/stderr ceiling for `systemctl` timer probes and user-scope control commands.
const MAX_TIMER_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// List both active and configured `*.timer` units in `scope`, merging `systemctl list-timers`,
/// `list-units --type=timer`, and `list-unit-files --type=timer`.
pub async fn list_systemd_timers(scope: TimerScope) -> Vec<SystemdTimerInfo> {
    if !command_in_path("systemctl") {
        return Vec::new();
    }

    let user_scope = scope.is_user();
    let env_scope = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let now_usec = current_unix_usec();

    let timers_json_fut = async {
        let mut cmd = sanitized_tokio_command("systemctl", env_scope).map_err(PkexecError::Io)?;
        if user_scope {
            cmd.arg("--user");
        }
        cmd.args(["list-timers", "--all", "--no-pager", "--output=json"]);
        run_command_output_bounded_async(
            cmd,
            SUBPROCESS_PROBE_TIMEOUT,
            MAX_TIMER_OUTPUT_BYTES,
            "systemctl list-timers --output=json",
        )
        .await
    };

    let units_json_fut = async {
        let mut cmd = sanitized_tokio_command("systemctl", env_scope).map_err(PkexecError::Io)?;
        if user_scope {
            cmd.arg("--user");
        }
        cmd.args([
            "list-units",
            "--type=timer",
            "--all",
            "--no-pager",
            "--output=json",
        ]);
        run_command_output_bounded_async(
            cmd,
            SUBPROCESS_PROBE_TIMEOUT,
            MAX_TIMER_OUTPUT_BYTES,
            "systemctl list-units --type=timer --output=json",
        )
        .await
    };

    let enablement_fut = list_systemd_unit_enablement(user_scope);

    let (timers_res, units_res, enable_map) =
        tokio::join!(timers_json_fut, units_json_fut, enablement_fut);

    let mut timers = match timers_res {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            match parse_timers_json(&stdout, scope, now_usec) {
                Ok(parsed) => parsed,
                Err(_) => list_timers_text_fallback(user_scope, scope).await,
            }
        }
        _ => list_timers_text_fallback(user_scope, scope).await,
    };

    let unit_states = match units_res {
        Ok(out) if out.status.success() => {
            parse_timer_units_state_json(&String::from_utf8_lossy(&out.stdout))
        }
        _ => HashMap::new(),
    };

    let mut seen: HashSet<String> = HashSet::with_capacity(timers.len() + enable_map.len());
    for timer in &mut timers {
        seen.insert(timer.unit.clone());
        if let Some((active, sub, desc)) = unit_states.get(&timer.unit) {
            timer.active_state = active.clone();
            timer.sub_state = sub.clone();
            if timer.description.is_empty() {
                timer.description = desc.clone();
            }
        }
        if let Some(en) = lookup_unit_enablement(&enable_map, &timer.unit) {
            timer.enabled_state = en.to_string();
        }
    }

    // Include non-template `.timer` unit files present on disk that are inactive/disabled and
    // therefore absent from `list-timers --all` (e.g. disabled optional Arch timers).
    for (unit, en_state) in &enable_map {
        if unit.ends_with(".timer")
            && !unit.contains("@.")
            && is_valid_timer_unit(unit)
            && !seen.contains(unit)
        {
            let (active_state, sub_state, description) = unit_states
                .get(unit)
                .cloned()
                .unwrap_or_else(|| ("inactive".to_string(), "dead".to_string(), String::new()));
            let is_protected = !user_scope && is_protected_critical_system_timer(unit);
            timers.push(SystemdTimerInfo {
                unit: unit.clone(),
                activates: default_activates_for_timer(unit),
                scope,
                next_unix_usec: None,
                left_usec: None,
                last_unix_usec: None,
                passed_usec: None,
                next_text: None,
                left_text: None,
                last_text: None,
                passed_text: None,
                active_state,
                sub_state,
                enabled_state: en_state.clone(),
                description,
                is_protected,
            });
        }
    }

    timers.sort_by(|a, b| {
        let a_has_next = a.next_unix_usec.is_some() || a.next_text.is_some();
        let b_has_next = b.next_unix_usec.is_some() || b.next_text.is_some();
        b_has_next
            .cmp(&a_has_next)
            .then_with(|| a.next_unix_usec.cmp(&b.next_unix_usec))
            .then_with(|| a.unit.cmp(&b.unit))
    });
    timers
}

async fn list_timers_text_fallback(user_scope: bool, scope: TimerScope) -> Vec<SystemdTimerInfo> {
    let env_scope = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let Ok(mut cmd) = sanitized_tokio_command("systemctl", env_scope) else {
        return Vec::new();
    };
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args(["list-timers", "--all", "--no-pager"]);
    let Ok(out) = run_command_output_bounded_async(
        cmd,
        SUBPROCESS_PROBE_TIMEOUT,
        MAX_TIMER_OUTPUT_BYTES,
        "systemctl list-timers",
    )
    .await
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_timers_text(&String::from_utf8_lossy(&out.stdout), scope)
}

/// Validate timer unit & safety guard and return the `(program, args)` invocation for
/// `enable --now` / `disable --now` without executing a subprocess.
pub fn build_toggle_timer_invocation(
    scope: TimerScope,
    unit: &str,
    enable: bool,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_timer_unit(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd timer unit identifier: {unit}"
        )));
    }
    if !scope.is_user() && !enable && is_protected_critical_system_timer(unit) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to disable protected critical system timer '{unit}'"
        )));
    }
    let verb = if enable { "enable" } else { "disable" };
    if scope.is_user() {
        Ok((
            "systemctl",
            vec![
                "--user".to_string(),
                verb.to_string(),
                "--now".to_string(),
                unit.to_string(),
            ],
        ))
    } else {
        Ok((
            "pkexec",
            vec![
                "systemctl".to_string(),
                verb.to_string(),
                "--now".to_string(),
                unit.to_string(),
            ],
        ))
    }
}

/// Validate target unit and return the `(program, args)` invocation to run a timer's activated
/// task immediately via `systemctl start <activates_unit>`.
pub fn build_trigger_timer_now_invocation(
    scope: TimerScope,
    activates_unit: &str,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_timer_or_service_unit(activates_unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {activates_unit}"
        )));
    }
    if scope.is_user() {
        Ok((
            "systemctl",
            vec![
                "--user".to_string(),
                "start".to_string(),
                activates_unit.to_string(),
            ],
        ))
    } else {
        Ok((
            "pkexec",
            vec![
                "systemctl".to_string(),
                "start".to_string(),
                activates_unit.to_string(),
            ],
        ))
    }
}

async fn run_systemctl_invocation(
    program: &'static str,
    args: Vec<String>,
    user_scope: bool,
    desc: &str,
) -> Result<(), SystemOpsError> {
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is not available in PATH".into(),
        ));
    }
    if !user_scope && !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not available in PATH for privileged system timer control".into(),
        ));
    }
    let timeout = if user_scope {
        USER_CONTROL_TIMEOUT
    } else {
        POLKIT_CONTROL_TIMEOUT
    };

    if !user_scope {
        return crate::polkit::run_pkexec_strict_async(&args, timeout, desc)
            .await
            .map(|_| ())
            .map_err(|err| match err {
                crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
                    "pkexec is not available in PATH for privileged system timer control".into(),
                ),
                crate::polkit::PkexecError::Dismissed => SystemOpsError::PermissionDenied(
                    "Polkit authentication cancelled or dismissed".into(),
                ),
                crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
                    SystemOpsError::PermissionDenied(msg)
                }
                other => SystemOpsError::CommandFailed(other.to_string()),
            });
    }

    let mut cmd = sanitized_tokio_command(program, SessionEnvScope::UserBus)
        .map_err(SystemOpsError::Io)?;
    cmd.args(&args);

    let out = run_command_output_bounded_async(cmd, timeout, MAX_TIMER_OUTPUT_BYTES, desc)
        .await
        .map_err(|err| match err {
            PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
            PkexecError::TimedOut { .. } => {
                SystemOpsError::CommandFailed(format!("timed out running {desc}"))
            }
            other => SystemOpsError::CommandFailed(other.to_string()),
        })?;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{program} exited with status {code}")
        };
        return Err(SystemOpsError::CommandFailed(detail));
    }

    Ok(())
}

/// Enable or disable a user (`systemctl --user`) or system (`pkexec systemctl`) `.timer` unit.
pub async fn toggle_timer_enabled(
    scope: TimerScope,
    unit: &str,
    enable: bool,
) -> Result<(), SystemOpsError> {
    let (program, args) = build_toggle_timer_invocation(scope, unit, enable)?;
    run_systemctl_invocation(program, args, scope.is_user(), unit).await
}

/// Trigger a timer's activated unit immediately (`systemctl [--user] start <activates_unit>`).
pub async fn trigger_timer_now(
    scope: TimerScope,
    activates_unit: &str,
) -> Result<(), SystemOpsError> {
    let (program, args) = build_trigger_timer_now_invocation(scope, activates_unit)?;
    run_systemctl_invocation(program, args, scope.is_user(), activates_unit).await
}
