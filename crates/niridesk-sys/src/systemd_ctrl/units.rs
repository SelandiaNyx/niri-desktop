//! User + System systemd unit validation, critical/fatal protection guards, Polkit/user
//! control invocations and bounded `systemctl cat` inspection.
//!
//! - **Does NOT own**: `systemd-analyze` boot profiling or Snapper listing (`boot_and_snapper.rs`).

use super::{ServiceError, transport};
use crate::process_ctrl::sanitize_multiline_text;
use crate::system_ops::{SystemOpsError, SystemdUnitAction};

/// Limit text shown in the definition viewer independently of the transport byte limit.
pub const MAX_UNIT_DEFINITION_BYTES: usize = 32 * 1024;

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

/// Separate "foo@instance" from "foo". Guard the stem before applying any
/// service suffix inference. The mutation API subsequently requires an exact name.
fn service_stem(unit: &str) -> Option<&str> {
    let stem = unit
        .strip_suffix(".service")
        .or_else(|| (!unit.contains('.')).then_some(unit))?;
    Some(stem.split_once('@').map_or(stem, |(base, _)| base))
}

pub fn is_restart_fatal_system_unit(unit: &str) -> bool {
    let unit = unit.trim();
    if let Some(socket) = unit.strip_suffix(".socket") {
        return matches!(socket, "dbus" | "dbus-broker");
    }
    if unit.starts_with("user@") || unit.starts_with("user-runtime-dir@") {
        return service_stem(unit).is_some();
    }
    matches!(
        service_stem(unit),
        Some(
            "dbus"
                | "dbus-broker"
                | "systemd-logind"
                | "greetd"
                | "display-manager"
                | "ly"
                | "lightdm"
                | "gdm"
                | "sddm"
                | "lxdm"
        )
    )
}

pub fn is_protected_critical_system_unit(unit: &str) -> bool {
    let unit = unit.trim();
    is_restart_fatal_system_unit(unit)
        || matches!(
            unit,
            "systemd-journald.socket"
                | "systemd-journald-dev-log.socket"
                | "systemd-journald-audit.socket"
                | "systemd-udevd-control.socket"
                | "systemd-udevd-kernel.socket"
        )
        || matches!(
            service_stem(unit),
            Some(
                "systemd-journald"
                    | "systemd-udevd"
                    | "systemd-networkd"
                    | "systemd-resolved"
                    | "polkit"
            )
        )
        || service_stem(unit).is_some_and(|name| name.eq_ignore_ascii_case("networkmanager"))
}

pub(super) fn protects_session(unit: &str, user: bool, action: SystemdUnitAction) -> bool {
    use SystemdUnitAction::*;
    let stem = service_stem(unit);
    // These are command-style units, not software switches. "Start" itself would
    // request a machine/session transition outside the reviewed service operation.
    if matches!(
        stem,
        Some(
            "systemd-halt"
                | "systemd-poweroff"
                | "systemd-reboot"
                | "systemd-soft-reboot"
                | "systemd-kexec"
                | "systemd-exit"
                | "systemd-suspend"
                | "systemd-hibernate"
                | "systemd-hybrid-sleep"
                | "systemd-suspend-then-hibernate"
                | "systemd-offline-update"
                | "systemd-system-update-cleanup"
                | "systemd-sysupdate-reboot"
        )
    ) {
        return true;
    }
    if !user
        && crate::is_protected_critical_system_timer(unit)
        && matches!(action, Stop | Disable | Restart)
    {
        return true;
    }
    if user {
        let core = matches!(stem, Some("dbus" | "dbus-broker" | "niri" | "niri-session"))
            || matches!(unit, "dbus.socket" | "dbus-broker.socket");
        return match action {
            Stop | Disable => core || stem == Some("niridesk-shell"),
            Restart => core,
            _ => false,
        };
    }
    match action {
        Stop | Disable => is_protected_critical_system_unit(unit),
        Restart => is_restart_fatal_system_unit(unit),
        _ => false,
    }
}

/// Pure precheck for the UI and for *all* names observed in a live manager response.
/// A positive decision is never authorization: the transaction still validates identity.
pub fn check_service_action(
    unit: &str,
    user: bool,
    action: SystemdUnitAction,
) -> Result<(), ServiceError> {
    if !is_valid_systemd_unit_name(unit) {
        return Err(ServiceError::Invalid);
    }
    if protects_session(unit, user, action) {
        return Err(ServiceError::Protected);
    }
    let (stem, kind) = unit.rsplit_once('.').ok_or(ServiceError::Invalid)?;
    if !matches!(kind, "service" | "timer" | "socket") {
        return Err(ServiceError::Invalid);
    }
    if stem.ends_with('@') {
        return Err(ServiceError::Template);
    }
    Ok(())
}

/// The same argv is used after both preflight and confirmation. Avoid job replacement,
/// suffix inference, --force, --now and the service manager's own password prompt.
pub fn build_systemd_control_invocation(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    check_service_action(unit, user_scope, action)?;
    let mut args = Vec::new();
    if !user_scope {
        args.push("systemctl".to_string());
    }
    args.extend(transport::flags(user_scope).map(String::from));
    if !matches!(
        action,
        SystemdUnitAction::Enable | SystemdUnitAction::Disable
    ) {
        args.push("--job-mode=fail".to_string());
    }
    args.extend([action.as_cli_verb(), "--", unit].map(String::from));
    Ok((if user_scope { "systemctl" } else { "pkexec" }, args))
}

/// Compatibility entry point for callers which already obtained confirmation.
pub async fn control_systemd_unit(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(), SystemOpsError> {
    let plan = super::prepare_service_action(unit, user_scope, action).await?;
    let outcome = super::apply_service_action(plan).await;
    outcome.result.map_err(Into::into)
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

/// Bounded read-only inspection. Unlike mutations, explicitly named templates are safe.
pub async fn inspect_systemd_unit_definition(
    unit: &str,
    user_scope: bool,
) -> Result<String, SystemOpsError> {
    if !is_valid_systemd_unit_name(unit) && !super::inventory_name(unit) {
        return Err(ServiceError::Invalid.into());
    }
    let text = transport::read(user_scope, &["cat", "--", unit], transport::READ_LIMIT).await?;
    Ok(truncate_utf8_with_notice(
        &sanitize_multiline_text(text.trim_end()),
        MAX_UNIT_DEFINITION_BYTES,
    ))
}
