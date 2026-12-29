//! Preserve the existing numbered Snapper request API and description
//! validation. Boot selection has a separate typed administrator contract.
//! No generated scripts, generic installation or GRUB mutation here.

use crate::deep_kernel::{is_bidi_or_control, sanitize_error_token};
use crate::system_ops::SystemOpsError;

pub(super) fn is_valid_snapper_config_name(config: &str) -> bool {
    // Snapper treats -c as a single required argument and appends its value
    // under CONFIGS_DIR. Share the path-component guard with list-configs:
    // allow a separator in "arch.vol", never a leading dot, "..", slash,
    // option prefix, non-ASCII byte or a trailing empty segment.
    crate::os_convergence::snapper_coredump::is_safe_snapper_config_name(config)
}

/// Build validated `pkexec` argv for creating a numbered Snapper snapshot without invoking a shell.
pub fn build_snapper_create_polkit_args(
    config: &str,
    description: &str,
) -> Result<Vec<String>, SystemOpsError> {
    if !is_valid_snapper_config_name(config) {
        return Err(SystemOpsError::Validation(format!(
            "invalid snapper config name '{}' (expected a safe ASCII component)",
            sanitize_error_token(config, 64)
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
        config.to_string(),
        "create".to_string(),
        "--print-number".to_string(),
        "--description".to_string(),
        clean_desc.to_string(),
    ])
}

// Keep the existing facade. Creation is now tied to the exact selected
// configuration, with a unique marker and post-authorization verification.
pub use crate::os_convergence::snapper_coredump::create_snapper_snapshot_via_polkit;
