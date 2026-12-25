//! Read-only inspector for isolated Niri guard KDL files with concurrent `niri validate` checks.
//!
//! - **What this file owns**: `NiriGuardsAudit`, `inspect_niri_guard_kdls`, and
//!   `join_niri_guard_validations`.
//! - **Safety & degradation boundary**: Accepts valid regular-file symlinks (Stow / chezmoi
//!   dotfiles), rejects dangling/non-regular/oversized files, runs pure-Rust checks before
//!   spawning `niri validate` with a per-file 3 s timeout, and conservatively marks panicked
//!   tasks as invalid.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::MAX_AUDIT_CONFIG_BYTES;
use super::kdl_syntax::{validate_custom_window_rules_kdl_text, validate_kdl_structural_syntax};
use crate::niri::validate_niri_config;
use crate::system_ops::command_in_path;

#[derive(Debug, Default)]
pub(in crate::system_ops::health_audit) struct NiriGuardsAudit {
    pub missing: Vec<&'static str>,
    pub invalid: Vec<&'static str>,
}

pub(in crate::system_ops::health_audit) async fn inspect_niri_guard_kdls(niri_dir: &Path) -> NiriGuardsAudit {
    let specs: [(&str, &str, bool); 4] = [
        (
            "conf/custom-window-rules.kdl",
            "custom-window-rules.kdl",
            true,
        ),
        ("conf/custom-binds.kdl", "custom-binds.kdl", false),
        ("conf/render-guard.kdl", "render-guard.kdl", false),
        ("conf/workspaces.kdl", "workspaces.kdl", false),
    ];

    let niri_canon = fs::canonicalize(niri_dir).ok();
    let mut audit = NiriGuardsAudit::default();
    let mut niri_validate_targets: Vec<(&'static str, PathBuf)> = Vec::new();

    for (rel, label, is_window_rules) in specs {
        let path = niri_dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                audit.missing.push(label);
                continue;
            }
            Err(_) => {
                audit.invalid.push(label);
                continue;
            }
        };

        if meta.file_type().is_symlink() {
            let Ok(target_c) = fs::canonicalize(&path) else {
                audit.invalid.push(label);
                continue;
            };
            // Allow valid regular-file symlinks (Stow / chezmoi dotfiles); reject dangling or non-file targets.
            if !target_c.is_file() {
                audit.invalid.push(label);
                continue;
            }
            let _ = &niri_canon;
        } else if !meta.is_file() {
            audit.invalid.push(label);
            continue;
        }

        if meta.len() > MAX_AUDIT_CONFIG_BYTES {
            audit.invalid.push(label);
            continue;
        }

        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
            &path,
            MAX_AUDIT_CONFIG_BYTES as usize,
            false,
        ) else {
            audit.invalid.push(label);
            continue;
        };

        let structural_res = if is_window_rules {
            validate_custom_window_rules_kdl_text(&raw)
        } else if label == "workspaces.kdl" {
            validate_kdl_structural_syntax(&raw)
                .and_then(|()| crate::workspaces_config::validate_workspaces_kdl_text(&raw))
        } else {
            validate_kdl_structural_syntax(&raw)
        };
        if structural_res.is_err() {
            audit.invalid.push(label);
            continue;
        }

        niri_validate_targets.push((label, path));
    }

    if command_in_path("niri") && !niri_validate_targets.is_empty() {
        let results = join_niri_guard_validations(niri_validate_targets).await;
        for (label, ok) in results {
            if !ok {
                audit.invalid.push(label);
            }
        }
    }

    audit
}

/// Concurrently validate an arbitrary number of Niri guard KDL files with per-file timeouts,
/// preserving input ordering and conservatively marking panicked tasks as invalid.
pub(in crate::system_ops::health_audit) async fn join_niri_guard_validations(
    targets: Vec<(&'static str, PathBuf)>,
) -> Vec<(&'static str, bool)> {
    let labels: Vec<&'static str> = targets.iter().map(|(label, _)| *label).collect();
    let mut ok_flags = vec![false; targets.len()];
    let mut join_set = tokio::task::JoinSet::new();

    for (idx, (_label, path)) in targets.into_iter().enumerate() {
        join_set.spawn(async move {
            let res =
                tokio::time::timeout(Duration::from_secs(3), validate_niri_config(&path)).await;
            (idx, matches!(res, Ok(Ok(()))))
        });
    }

    while let Some(joined) = join_set.join_next().await {
        if let Ok((idx, ok)) = joined
            && let Some(slot) = ok_flags.get_mut(idx)
        {
            *slot = ok;
        }
    }

    labels.into_iter().zip(ok_flags).collect()
}
