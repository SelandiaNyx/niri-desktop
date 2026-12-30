//! Shared display rendering and staging, plus the private snapshot module.
//! Display trials retain their own compositor acknowledgement and rollback.
//! Backup recovery uses a pinned installation and reviewed graph, never the
//! generic single-file writer or a forced Niri reload.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use super::models::DisplayOutputConfig;
use super::{NiriError, is_bidi_or_format_char};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::system_ops::create_unique_stage_dir;

mod archive;
mod capture;
mod manager;
mod policy;
mod restore;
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

fn copy_kdl_tree_nosymlink(src_root: &Path, dst_root: &Path) -> std::io::Result<()> {
    crate::system_ops::copy_kdl_tree(src_root, dst_root)
}

/// Validate a proposed replacement or removal in a disposable tree without
/// publishing it. Callers can keep a directory lock and recheck the target
/// after validation and before the atomic rename.
pub(crate) async fn validate_kdl_change(
    root: PathBuf,
    target_for_stage: PathBuf,
    content: Option<&str>,
) -> Result<(), NiriError> {
    validate_staged_change(root, target_for_stage, content, false).await
}

/// Catalog entries are complete top-level KDL documents. A customized
/// config.kdl may omit the selected fragment entirely, so validating only
/// the include tree could silently accept a malformed dormant fragment.
pub(crate) async fn validate_kdl_document(
    root: PathBuf,
    target: PathBuf,
    content: Option<&str>,
) -> Result<(), NiriError> {
    validate_staged_change(root, target, content, true).await
}

async fn validate_staged_change(
    root: PathBuf,
    target_for_stage: PathBuf,
    content: Option<&str>,
    whole_document: bool,
) -> Result<(), NiriError> {
    let content_bytes = content.map(|s| s.as_bytes().to_vec());
    let (stage_guard, check_target, fragment) =
        tokio::task::spawn_blocking(move || -> Result<_, NiriError> {
            let stage = create_unique_stage_dir("niridesk-niri-kdl-stage")?;
            let staged_root_dir = stage.0.clone();

            let (staged_target, check_target) = if root.is_file()
                && let Some(root_dir) = root.parent()
                && let Ok(rel_target) = target_for_stage.strip_prefix(root_dir)
            {
                if rel_target
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
                {
                    return Err(NiriError::Io(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "refusing unsafe staged KDL path: {}",
                            target_for_stage.display()
                        ),
                    )));
                }
                copy_kdl_tree_nosymlink(root_dir, &staged_root_dir)?;
                let st = staged_root_dir.join(rel_target);
                let root_name = root
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("config.kdl"));
                (st, staged_root_dir.join(root_name))
            } else {
                if content_bytes.is_none() || target_for_stage != root {
                    return Err(NiriError::ValidationFailed(
                        "cannot validate target outside a complete Niri configuration".into(),
                    ));
                }
                let fname = target_for_stage
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("staged.kdl"));
                let st = staged_root_dir.join(fname);
                (st.clone(), st)
            };

            if let Some(bytes) = content_bytes {
                crate::fs_safe::atomic_write_bytes_strict(&staged_target, &bytes, 0o600, true)?;
            } else {
                // Undo of a first-time edit restores absence, not an empty file.
                // A mandatory include must fail validation before removing it live.
                match fs::remove_file(&staged_target) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err.into()),
                }
            }
            Ok((stage, check_target, staged_target))
        })
        .await
        .map_err(|e| NiriError::Io(std::io::Error::other(e.to_string())))??;

    if whole_document && content.is_some() && fragment != check_target {
        validate_niri_config(&fragment).await?;
    }
    let validation_res = validate_niri_config(&check_target).await;
    drop(stage_guard);
    validation_res
}

/// Stage `new_content` into a `0o700` temporary tree, validate the full `root_config` via
/// `niri validate -c` BEFORE touching the live `target_file`, and only then commit atomically.
pub async fn atomic_write_kdl_validated(
    root_config: impl AsRef<Path>,
    target_file: impl AsRef<Path>,
    new_content: &str,
) -> Result<(), NiriError> {
    let root = root_config.as_ref().to_path_buf();
    let target = target_file.as_ref().to_path_buf();
    validate_kdl_change(root, target.clone(), Some(new_content)).await?;
    let final_bytes = new_content.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || -> Result<(), NiriError> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write_bytes(&target, &final_bytes)?;
        Ok(())
    })
    .await
    .map_err(|e| NiriError::Io(std::io::Error::other(e.to_string())))??;

    Ok(())
}

pub(super) fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Preserve Stow/chezmoi dotfile symlinks by writing atomically to the canonical target
    // and retaining the existing file's POSIX permission mode when present.
    let effective_target = match fs::symlink_metadata(target) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(target)?,
        _ => target.to_path_buf(),
    };
    let mode = fs::metadata(&effective_target)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o644);
    crate::fs_safe::atomic_write_bytes_strict(&effective_target, bytes, mode, false)
}
