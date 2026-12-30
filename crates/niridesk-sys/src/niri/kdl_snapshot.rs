//! Shared display rendering and validation, plus the private snapshot module.
//! Display trials retain their own compositor acknowledgement and rollback.
//! Backup recovery uses a pinned installation and reviewed graph, never the
//! generic single-file writer or a forced Niri reload.

use std::path::Path;

use super::models::DisplayOutputConfig;
use super::{NiriError, is_bidi_or_format_char};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};

mod archive;
mod calendar;
mod capture;
mod manager;
mod policy;
mod restore;
mod runner;
mod schedule;
mod stage;
#[cfg(test)]
mod tests;

pub use manager::{
    KdlBackup, KdlBackupDraft, KdlBackupIndex, KdlFileReview, KdlFileStatus, KdlRestoreReview,
    NiriSnapshotManager,
};

/// Escape a value for safe placement inside a double-quoted KDL literal `"..."`.
/// Escapes `\`, `"`, `\n`, `\r`, `\t`, and strips all ASCII/Unicode control characters plus
/// the canonical 17 Bidi/zero-width format characters to prevent injection or visual spoofing.
pub(super) fn escape_kdl_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || is_bidi_or_format_char(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Render `conf/display-settings.kdl` from typed `DisplayOutputConfig` entries.
pub fn render_display_settings_kdl(outputs: &[DisplayOutputConfig]) -> String {
    let mut kdl =
        String::from("// Managed by NiriDesk Studio — validated via `niri validate -c`\n");
    for out in outputs {
        let selector = out
            .match_selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&out.name);
        let escaped_name = escape_kdl_value(selector);
        kdl.push_str(&format!("output \"{escaped_name}\" {{\n"));
        if !out.enabled {
            kdl.push_str("    off\n}\n");
            continue;
        }
        if let Some(ref mode) = out.mode {
            let escaped_mode = escape_kdl_value(mode);
            kdl.push_str(&format!("    mode \"{escaped_mode}\"\n"));
        }
        let scale = if out.scale.is_finite() && out.scale > 0.0 {
            out.scale.clamp(0.1, 16.0)
        } else {
            1.0
        };
        // Preserve compositor fractions such as 160/120. Rounding them to
        // two places can move the logical edge after a file-watcher reload.
        let mut scale_text = scale.to_string();
        if !scale_text.contains('.') {
            scale_text.push_str(".00");
        }
        kdl.push_str(&format!("    scale {scale_text}\n"));
        let tf = super::display::OutputTransform::parse(out.transform.trim())
            .map(|transform| transform.kdl().to_owned())
            .unwrap_or_else(|| escape_kdl_value(&out.transform.trim().to_ascii_lowercase()));
        if !tf.is_empty() {
            kdl.push_str(&format!("    transform \"{tf}\"\n"));
        }
        if let Some((x, y)) = out.position {
            kdl.push_str(&format!("    position x={x} y={y}\n"));
        }
        if out.vrr_enabled {
            if out.vrr_on_demand {
                kdl.push_str("    variable-refresh-rate on-demand=true\n");
            } else {
                kdl.push_str("    variable-refresh-rate\n");
            }
        }
        kdl.push_str("}\n");
    }
    kdl
}

/// Validate a Niri KDL configuration file using the host `niri validate -c <path>` binary.
pub async fn validate_niri_config(config_path: impl AsRef<Path>) -> Result<(), NiriError> {
    let path = config_path.as_ref();
    let mut cmd = sanitized_tokio_command("niri", SessionEnvScope::Minimal)?;
    cmd.arg("validate").arg("-c").arg(path);
    run_validation(cmd).await
}

/// Private KDL workspaces inherit one pinned descriptor. A switched-out
/// source tree or a late change in the validator's own inputs invalidates
/// its verdict, even when the process reported successful parsing.
pub(super) async fn validate_staged(
    stage: &crate::system_ops::TempStageDir,
    relative: &Path,
) -> Result<(), NiriError> {
    let mut cmd = sanitized_tokio_command("niri", SessionEnvScope::Minimal)?;
    let root = stage.bind(cmd.as_std_mut())?;
    cmd.args(["validate", "-c"]).arg(root.join(relative));
    run_validation(cmd).await?;
    stage.verify()?;
    Ok(())
}

async fn run_validation(cmd: tokio::process::Command) -> Result<(), NiriError> {
    let output = crate::polkit::run_command_output_bounded_async(
        cmd,
        std::time::Duration::from_secs(5),
        1024 * 1024,
        "niri validate",
    )
    .await
    .map_err(|err| match err {
        crate::polkit::PkexecError::TimedOut { .. } => {
            NiriError::ValidationFailed("niri validate timed out".into())
        }
        crate::polkit::PkexecError::Io(io_err) => NiriError::Io(io_err),
        other => NiriError::Io(std::io::Error::other(other.to_string())),
    })?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    Err(NiriError::ValidationFailed(detail))
}
