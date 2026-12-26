//! User + System systemd unit validation, critical/fatal protection guards, Polkit/user
//! control invocations, enablement discovery, and bounded `systemctl cat` inspection.
//!
//! - **Does NOT own**: `systemd-analyze` boot profiling or Snapper listing (`boot_and_snapper.rs`).

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::Value;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async};
use crate::process_ctrl::{is_bidi_format_char, sanitize_display_text, sanitize_multiline_text};
use crate::system_ops::{SystemOpsError, SystemdUnitAction};

/// Hard cap (`32 KiB`) on `systemctl cat` unit file output returned to the UI.
pub const MAX_UNIT_DEFINITION_BYTES: usize = 32 * 1024;
/// Hard cap (`2 MiB`) on bulk `systemctl list-unit-files --output=json` output.
const MAX_LIST_UNITS_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
/// Hard cap on parsed unit-file records from bulk `list-unit-files --output=json`.
const MAX_UNIT_FILES_ENTRIES: usize = 16_384;
/// Hard cap (`1 MiB`) on single-unit `systemctl` query/control output.
const MAX_SINGLE_UNIT_OUTPUT_BYTES: usize = 1024 * 1024;

pub(super) fn command_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

/// Strictly validate a systemd unit name (`[a-zA-Z0-9._@-]`, non-empty, `<= 128` bytes,
/// no leading `-`/`.`/`@`, no trailing `.`, and no `..` traversal sequence).
pub fn is_valid_systemd_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && !unit.starts_with('.')
        && !unit.starts_with('@')
        && !unit.ends_with('.')
        && !unit.contains("..")
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// Return `true` for boot-fatal or session-critical system units (and their core `.socket`
/// companions) whose `stop` or `disable` action must be blocked.
pub fn is_protected_critical_system_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "user@.service"
        || (trimmed.starts_with("user@") && trimmed.ends_with(".service"))
    {
        return true;
    }
    let service_stem = if let Some(stem) = trimmed.strip_suffix(".service") {
        stem
    } else if let Some(stem) = trimmed.strip_suffix(".socket") {
        return matches!(
            stem,
            "dbus"
                | "dbus-broker"
                | "systemd-journald"
                | "systemd-journald-dev-log"
                | "systemd-journald-audit"
                | "systemd-udevd-control"
                | "systemd-udevd-kernel"
        );
    } else if !trimmed.contains('.') {
        trimmed
    } else {
        return false;
    };

    matches!(
        service_stem,
        "dbus"
            | "dbus-broker"
            | "systemd-journald"
            | "systemd-logind"
            | "systemd-udevd"
            | "polkit"
            | "NetworkManager"
    ) || service_stem.eq_ignore_ascii_case("networkmanager")
}

/// Return `true` for core D-Bus / login session system units where even `restart` would
/// immediately terminate active Wayland/D-Bus desktop sessions.
pub fn is_restart_fatal_system_unit(unit: &str) -> bool {
    let trimmed = unit.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "user@.service"
        || (trimmed.starts_with("user@") && trimmed.ends_with(".service"))
    {
        return true;
    }
    let service_stem = if let Some(stem) = trimmed.strip_suffix(".service") {
        stem
    } else if !trimmed.contains('.') {
        trimmed
    } else {
        return false;
    };

    matches!(service_stem, "dbus" | "dbus-broker" | "systemd-logind")
}

/// Validate unit identifier & safety guards and return the exact `(program, args)` invocation
/// without executing any external command.
pub fn build_systemd_control_invocation(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }

    if !user_scope {
        if matches!(action, SystemdUnitAction::Stop | SystemdUnitAction::Disable)
            && is_protected_critical_system_unit(unit)
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to {} protected critical system unit '{unit}'",
                action.as_cli_verb()
            )));
        }
        if action == SystemdUnitAction::Restart && is_restart_fatal_system_unit(unit) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to restart fatal core session/bus unit '{unit}'"
            )));
        }
    }

    let verb = action.as_cli_verb().to_string();
    if user_scope {
        Ok(("systemctl", vec!["--user".to_string(), verb, unit.to_string()]))
    } else {
        Ok(("pkexec", vec!["systemctl".to_string(), verb, unit.to_string()]))
    }
}

/// Control either a user-session (`systemctl --user`) or system-wide (`pkexec systemctl`)
/// systemd unit (`start`, `stop`, `restart`, `enable`, `disable`) with strict unit validation,
/// critical-unit guards, and execution timeouts.
pub async fn control_systemd_unit(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(), SystemOpsError> {
    let (program, args) = build_systemd_control_invocation(unit, user_scope, action)?;

    if !user_scope && !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is not available in PATH".into(),
        ));
    }
    if !user_scope && !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not available in PATH for privileged system unit control".into(),
        ));
    }

    let timeout = if user_scope {
        Duration::from_secs(15)
    } else {
        Duration::from_secs(60)
    };

    if !user_scope {
        let label = format!("systemctl {} {unit}", action.as_cli_verb());
        return match crate::polkit::run_pkexec_strict_async(&args, timeout, &label).await {
            Ok(_) => Ok(()),
            Err(crate::polkit::PkexecError::Dismissed) => Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            )),
            Err(crate::polkit::PkexecError::NotFound) => Err(SystemOpsError::CommandFailed(
                "pkexec is not available in PATH for privileged system unit control".into(),
            )),
            Err(err) => Err(SystemOpsError::CommandFailed(err.to_string())),
        };
    }

    let mut cmd = sanitized_tokio_command(program, SessionEnvScope::UserBus).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            SystemOpsError::CommandFailed("systemctl is not available in PATH".into())
        } else {
            SystemOpsError::Io(err)
        }
    })?;
    cmd.args(&args);

    let label = format!("{program} {} {unit}", action.as_cli_verb());
    let out = run_command_output_bounded_async(
        cmd,
        timeout,
        MAX_SINGLE_UNIT_OUTPUT_BYTES,
        &label,
    )
    .await
    .map_err(|err| match err {
        PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        PkexecError::TimedOut { .. } => {
            SystemOpsError::CommandFailed(format!("timed out running {label}"))
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = sanitize_display_text(&String::from_utf8_lossy(&out.stderr));
        let stdout = sanitize_display_text(&String::from_utf8_lossy(&out.stdout));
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

/// Parse JSON output from `systemctl [--user] list-unit-files --type=service,timer --no-pager --output=json`
/// into a `unit -> enablement_state` map (`"enabled"`, `"disabled"`, `"static"`, `"masked"`, etc.).
pub fn parse_unit_files_json(raw: &str) -> HashMap<String, String> {
    let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(arr.len().min(MAX_UNIT_FILES_ENTRIES));
    for item in arr.into_iter().take(MAX_UNIT_FILES_ENTRIES) {
        let Some(unit) = item
            .get("unit_file")
            .or_else(|| item.get("unit"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && !s.chars().any(|c| c.is_control() || is_bidi_format_char(c))
            })
        else {
            continue;
        };
        let Some(state) = item
            .get("state")
            .and_then(Value::as_str)
            .map(sanitize_display_text)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        map.insert(unit.to_string(), state);
    }
    map
}

/// Look up a unit's boot enablement state, falling back to its template (`foo@.service`)
/// when querying an instantiated unit (`foo@bar.service`).
pub fn lookup_unit_enablement<'a>(
    states: &'a HashMap<String, String>,
    unit: &str,
) -> Option<&'a str> {
    if let Some(exact) = states.get(unit) {
        return Some(exact.as_str());
    }
    if let Some((prefix, _)) = unit.split_once('@')
        && let Some((_, suffix)) = unit.rsplit_once('.')
    {
        let template = format!("{prefix}@.{suffix}");
        if let Some(tmpl_state) = states.get(&template) {
            return Some(tmpl_state.as_str());
        }
    }
    None
}

/// Query systemd boot enablement states (`enabled`, `disabled`, `static`, `masked`, etc.)
/// for user or system `.service`/`.timer` units with a 5s timeout and graceful empty fallback.
pub async fn list_systemd_unit_enablement(user_scope: bool) -> HashMap<String, String> {
    let scope = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let Ok(mut cmd) = sanitized_tokio_command("systemctl", scope) else {
        return HashMap::new();
    };
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args([
        "list-unit-files",
        "--type=service,timer",
        "--no-pager",
        "--output=json",
    ]);

    let label = if user_scope {
        "systemctl --user list-unit-files"
    } else {
        "systemctl list-unit-files"
    };
    let Ok(out) = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(5),
        MAX_LIST_UNITS_OUTPUT_BYTES,
        label,
    )
    .await
    else {
        return HashMap::new();
    };
    if !out.status.success() {
        return HashMap::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_unit_files_json(&text)
}

pub(super) fn truncate_utf8_with_notice(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    const NOTICE: &str = "\n... [truncated at 32 KiB]";
    if max_bytes < NOTICE.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_string();
    }
    let budget = max_bytes.saturating_sub(NOTICE.len());
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + NOTICE.len());
    out.push_str(&text[..end]);
    out.push_str(NOTICE);
    out
}

/// Read-only inspection of a unit's merged definition and drop-in overrides via
/// `systemctl [--user] cat --no-pager <unit>` (4s timeout, capped at 32 KiB).
pub async fn inspect_systemd_unit_definition(
    unit: &str,
    user_scope: bool,
) -> Result<String, SystemOpsError> {
    if !is_valid_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }
    let scope = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let mut cmd = sanitized_tokio_command("systemctl", scope).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            SystemOpsError::CommandFailed("systemctl is not available in PATH".into())
        } else {
            SystemOpsError::Io(err)
        }
    })?;
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args(["cat", "--no-pager", "--", unit]);

    let label = if user_scope {
        format!("systemctl --user cat {unit}")
    } else {
        format!("systemctl cat {unit}")
    };
    let out = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(4),
        MAX_SINGLE_UNIT_OUTPUT_BYTES,
        &label,
    )
    .await
    .map_err(|err| match err {
        PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        PkexecError::TimedOut { .. } => {
            SystemOpsError::CommandFailed(format!("timed out reading unit definition for {unit}"))
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;

    if !out.status.success() {
        let stderr = sanitize_display_text(&String::from_utf8_lossy(&out.stderr));
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("no unit definition files found for {unit}")
        } else {
            stderr
        }));
    }

    let raw = sanitize_multiline_text(String::from_utf8_lossy(&out.stdout).trim_end());
    Ok(truncate_utf8_with_notice(&raw, MAX_UNIT_DEFINITION_BYTES))
}
