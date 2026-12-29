//! User and system unit validation, a reviewed compatibility entry point
//! and bounded definition inspection. System jobs require service-v1.
//!
//! - **Does NOT own**: `systemd-analyze` boot profiling (`boot_profile.rs`).

use super::{ServiceError, transport};
use crate::process_ctrl::sanitize_multiline_text;
use crate::system_ops::{SystemOpsError, SystemdUnitAction};

/// Limit text shown in the definition viewer independently of the transport byte limit.
pub const MAX_UNIT_DEFINITION_BYTES: usize = 32 * 1024;

pub use niridesk_config::services::{
    check_service_action, is_protected_critical_system_unit, is_restart_fatal_system_unit,
    is_valid_systemd_unit_name,
};

/// Test-only preview. System jobs need a concrete reviewed request and
/// never execute this preview or invoke an authorization program directly.
#[cfg(test)]
pub(crate) fn build_systemd_control_invocation(
    unit: &str,
    user_scope: bool,
    action: SystemdUnitAction,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    use niridesk_config::services::{SYSTEMCTL, control_arguments};
    let args = control_arguments(unit, user_scope, action)?;
    Ok((if user_scope { "systemctl" } else { SYSTEMCTL }, args))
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
