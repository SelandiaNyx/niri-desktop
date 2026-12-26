//! Staged preview and transactional importer for portable `.tar.gz` migration bundles.
//!
//! - **What this file owns**: Running `tar_guard` extraction strictly on `spawn_blocking`,
//!   verifying manifest version/duplicates/SHA-256 digests and JSON/JSONC/env syntax, gating
//!   Niri KDL files with isolated `niri validate -c`, snapshotting existing host files, and
//!   atomically applying changes with full rollback on any failure.
//! - **Explicitly does NOT touch**: Tar stream decoding or symlink/gzip-bomb filtering
//!   (`tar_guard.rs`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::super::bundle_export::{
    PortableBundleImportOutcome, PortableBundleManifest, PortableBundlePreview,
    PortableBundlePreviewEntry, PortableBundleRoots, ensure_no_symlink_components_under,
    is_portable_bundle_allowlisted,
};
use super::super::user_env_dropin::{
    unquote_systemd_env_value, validate_env_value, validate_posix_env_key,
};
use super::super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ENTRIES,
    MAX_BUNDLE_SINGLE_FILE_BYTES, MAX_USER_ENV_VARS,
};
use super::tar_guard::{extract_archive_pure_rust, verify_extracted_tree_recursive};
use crate::db::sha256_hex;
use crate::fs_safe::atomic_write_bytes_strict;
use crate::niri::validate_niri_config;
use crate::system_ops::{
    SystemOpsError, TempStageDir, command_in_path, copy_kdl_tree, create_config_backup_bytes,
    create_unique_stage_dir,
};

async fn inspect_and_extract_bundle_staged(
    archive_path: &Path,
) -> Result<(TempStageDir, Vec<(String, u64)>, PortableBundleManifest), SystemOpsError> {
    let archive_owned = archive_path.to_path_buf();
    let (stage, regular_entries) =
        tokio::task::spawn_blocking(move || -> Result<_, SystemOpsError> {
            let stage = create_unique_stage_dir("niridesk-bundle-stage")?;
            let entries = extract_archive_pure_rust(&archive_owned, &stage.0)?;
            Ok((stage, entries))
        })
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    // Post-extraction filesystem verification inside `0o700` staging tree:
    // verify zero symlinks on disk, manifest integrity, duplicate-free entries, SHA-256 digests,
    // and config syntax.
    let stage_root = stage.0.clone();
    let entries_clone = regular_entries.clone();
    let manifest =
        tokio::task::spawn_blocking(move || -> Result<PortableBundleManifest, SystemOpsError> {
            verify_extracted_tree_recursive(&stage_root, &stage_root)?;

            let manifest_path = stage_root.join(BUNDLE_MANIFEST_FILENAME);
            let manifest_bytes = crate::fs_safe::read_bytes_bounded_strict(
                &manifest_path,
                MAX_BUNDLE_SINGLE_FILE_BYTES as usize,
                true,
            )?;
            let manifest: PortableBundleManifest = serde_json::from_slice(&manifest_bytes)?;
            if manifest.format_version != BUNDLE_FORMAT_VERSION {
                return Err(SystemOpsError::Validation(format!(
                    "unsupported portable bundle version {}",
                    manifest.format_version
                )));
            }
            if manifest.files.len() > MAX_BUNDLE_ENTRIES {
                return Err(SystemOpsError::Validation(format!(
                    "bundle manifest exceeds {MAX_BUNDLE_ENTRIES} entry limit"
                )));
            }

            let mut digest_map: HashMap<&str, (&str, u64)> =
                HashMap::with_capacity(manifest.files.len());
            for f in &manifest.files {
                if digest_map
                    .insert(f.archive_path.as_str(), (f.sha256.as_str(), f.byte_len))
                    .is_some()
                {
                    return Err(SystemOpsError::Validation(format!(
                        "duplicate manifest entry '{}'",
                        f.archive_path
                    )));
                }
            }

            // Fail closed: EVERY non-manifest file extracted from the archive MUST appear in
            // `manifest.files` with a matching SHA-256 digest, and no orphan manifest entry may remain.
            let mut seen_manifest_paths = HashSet::with_capacity(entries_clone.len());
            for (rel, _) in &entries_clone {
                if rel.starts_with('/') || rel.contains("..") || rel.starts_with('-') {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "unsafe archive member path '{rel}'"
                    )));
                }
                let extracted_file = stage_root.join(rel);
                let bytes = crate::fs_safe::read_bytes_bounded_strict(
                    &extracted_file,
                    MAX_BUNDLE_SINGLE_FILE_BYTES as usize,
                    true,
                )?;
                let Some(&(expected_sha, expected_len)) = digest_map.get(rel.as_str()) else {
                    return Err(SystemOpsError::Validation(format!(
                        "archive member '{rel}' is missing from manifest.files"
                    )));
                };
                seen_manifest_paths.insert(rel.as_str());
                if bytes.len() as u64 != expected_len {
                    return Err(SystemOpsError::Validation(format!(
                        "byte length mismatch for '{rel}' in portable bundle"
                    )));
                }
                if sha256_hex(&bytes) != expected_sha {
                    return Err(SystemOpsError::Validation(format!(
                        "SHA-256 checksum mismatch for '{rel}' in portable bundle"
                    )));
                }

                if rel == "config/zed/settings.json" {
                    let text = std::str::from_utf8(&bytes).map_err(|_| {
                        SystemOpsError::Validation(
                            "config/zed/settings.json must be valid UTF-8".into(),
                        )
                    })?;
                    crate::system_ops::validate_jsonc_text(text).map_err(|e| {
                        SystemOpsError::Validation(format!("invalid JSONC in '{rel}': {e}"))
                    })?;
                } else if rel.ends_with(".json") {
                    serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|e| {
                        SystemOpsError::Validation(format!("invalid JSON in '{rel}': {e}"))
                    })?;
                } else if rel == "config/environment.d/61-niridesk-user-env.conf" {
                    let text = std::str::from_utf8(&bytes).map_err(|_| {
                        SystemOpsError::Validation(
                            "61-niridesk-user-env.conf must be valid UTF-8".into(),
                        )
                    })?;
                    let mut seen_env_keys = HashSet::new();
                    for line in text.lines() {
                        let t = line.trim();
                        if t.is_empty() || t.starts_with('#') {
                            continue;
                        }
                        let (k, v) = t.split_once('=').ok_or_else(|| {
                            SystemOpsError::Validation(
                                "invalid assignment in 61-niridesk-user-env.conf".into(),
                            )
                        })?;
                        let key = validate_posix_env_key(k)?;
                        if !seen_env_keys.insert(key) {
                            return Err(SystemOpsError::Validation(
                                "duplicate key in 61-niridesk-user-env.conf".into(),
                            ));
                        }
                        if seen_env_keys.len() > MAX_USER_ENV_VARS {
                            return Err(SystemOpsError::Validation(format!(
                                "61-niridesk-user-env.conf exceeds {MAX_USER_ENV_VARS} variables"
                            )));
                        }
                        validate_env_value(&unquote_systemd_env_value(v))?;
                    }
                }
            }

            for f in &manifest.files {
                if !seen_manifest_paths.contains(f.archive_path.as_str()) {
                    return Err(SystemOpsError::Validation(format!(
                        "manifest entry '{}' missing from archive payload",
                        f.archive_path
                    )));
                }
            }

            Ok(manifest)
        })
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    Ok((stage, regular_entries, manifest))
}

/// Preview a portable `.tar.gz` migration bundle using tar-slip-proof extraction
/// and `0o700` staged manifest verification without mutating any host config files.
pub async fn preview_portable_bundle(
    archive_path: &Path,
) -> Result<PortableBundlePreview, SystemOpsError> {
    let roots = PortableBundleRoots::from_default_paths();
    preview_portable_bundle_in(&roots, archive_path).await
}

/// Testable tar-slip-proof bundle preview against explicit [`PortableBundleRoots`].
pub async fn preview_portable_bundle_in(
    roots: &PortableBundleRoots,
    archive_path: &Path,
) -> Result<PortableBundlePreview, SystemOpsError> {
    let (stage, regular_entries, manifest) = inspect_and_extract_bundle_staged(archive_path).await?;
    drop(stage);

    let mut total_uncompressed_bytes = 0_u64;
    let mut has_niri_kdl = false;
    let mut archive_entries = Vec::with_capacity(regular_entries.len());

    for (rel, byte_len) in regular_entries {
        total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(byte_len);
        if rel.starts_with("niri/") && rel.ends_with(".kdl") {
            has_niri_kdl = true;
        }
        let category = is_portable_bundle_allowlisted(&rel);
        let will_overwrite = roots
            .resolve_target_path(&rel)
            .is_some_and(|(dst, _)| fs::symlink_metadata(&dst).is_ok());
        archive_entries.push(PortableBundlePreviewEntry {
            archive_path: rel,
            category,
            byte_len,
            is_manifest: false,
            existing_target_will_overwrite: will_overwrite,
        });
    }

    Ok(PortableBundlePreview {
        archive_path: archive_path.to_path_buf(),
        manifest: Some(manifest),
        archive_entries,
        total_uncompressed_bytes,
        has_niri_kdl,
    })
}

/// Transactionally import a portable `.tar.gz` bundle into user config/state directories:
/// 1. Validates tar entries against tar-slip, symlinks, gzip bombs, and explicit portable allowlist.
/// 2. Extracts to `0o700` temp staging dir and verifies manifest & SHA-256 digests.
/// 3. Validates bundled Niri KDL files in an isolated staging copy via `niri validate -c`.
/// 4. Backs up every existing target file into `config-backups/` before applying.
/// 5. Atomically writes each file with symlink checks and full rollback on any error.
pub async fn import_portable_bundle_transactional(
    archive_path: &Path,
) -> Result<PortableBundleImportOutcome, SystemOpsError> {
    let roots = PortableBundleRoots::from_default_paths();
    import_portable_bundle_transactional_in(&roots, archive_path).await
}

/// Testable transactional bundle importer against explicit [`PortableBundleRoots`].
pub async fn import_portable_bundle_transactional_in(
    roots: &PortableBundleRoots,
    archive_path: &Path,
) -> Result<PortableBundleImportOutcome, SystemOpsError> {
    let (stage_extract, regular_entries, _manifest) =
        inspect_and_extract_bundle_staged(archive_path).await?;

    let kdl_rel_paths: Vec<String> = regular_entries
        .iter()
        .filter(|(r, _)| r.starts_with("niri/") && r.ends_with(".kdl"))
        .map(|(r, _)| r.clone())
        .collect();

    let mut kdl_validated = false;
    if !kdl_rel_paths.is_empty() && command_in_path("niri") {
        let host_niri_dir = roots.niri_dir.clone();
        let stage_niri_src = stage_extract.0.join("niri");
        let kdl_rels_clone = kdl_rel_paths.clone();

        let (kdl_stage, validate_targets) = tokio::task::spawn_blocking(
            move || -> Result<(TempStageDir, Vec<PathBuf>), SystemOpsError> {
                let kdl_stage = create_unique_stage_dir("niridesk-bundle-kdl-val")?;
                copy_kdl_tree(&host_niri_dir, &kdl_stage.0)?;

                let mut targets = Vec::new();
                for rel in &kdl_rels_clone {
                    let sub_rel = rel.strip_prefix("niri/").unwrap_or(rel);
                    let src = stage_niri_src.join(sub_rel);
                    let dst = kdl_stage.0.join(sub_rel);
                    let bytes = crate::fs_safe::read_bytes_bounded_strict(
                        &src,
                        MAX_BUNDLE_SINGLE_FILE_BYTES as usize,
                        true,
                    )?;
                    atomic_write_bytes_strict(&dst, &bytes, 0o600, true)?;
                    targets.push(dst);
                }

                let root_cfg = kdl_stage.0.join("config.kdl");
                if root_cfg.is_file() {
                    Ok((kdl_stage, vec![root_cfg]))
                } else {
                    Ok((kdl_stage, targets))
                }
            },
        )
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

        for target in &validate_targets {
            validate_niri_config(target).await?;
        }
        drop(kdl_stage);
        kdl_validated = true;
    }

    let roots_owned = roots.clone();
    let stage_root = stage_extract.0.clone();
    let entries_to_apply = regular_entries.clone();

    let apply_res =
        tokio::task::spawn_blocking(move || -> Result<PortableBundleImportOutcome, SystemOpsError> {
            let mut prepared: Vec<(PathBuf, PathBuf, u32, Vec<u8>, String)> =
                Vec::with_capacity(entries_to_apply.len());

            for (rel, _) in &entries_to_apply {
                let Some((dst_path, mode)) = roots_owned.resolve_target_path(rel) else {
                    continue;
                };
                let base_root = if rel.starts_with("niri/") {
                    &roots_owned.niri_dir
                } else if rel.starts_with("config/") {
                    &roots_owned.xdg_config_dir
                } else {
                    &roots_owned.state_dir
                };
                ensure_no_symlink_components_under(base_root, &dst_path)?;
                let bytes = crate::fs_safe::read_bytes_bounded_strict(
                    &stage_root.join(rel),
                    MAX_BUNDLE_SINGLE_FILE_BYTES as usize,
                    true,
                )?;
                prepared.push((dst_path, base_root.clone(), mode, bytes, rel.clone()));
            }

            // Snapshot existing files into `config-backups/` and retain in-memory rollback buffers.
            let mut rollback: Vec<(PathBuf, u32, Option<Vec<u8>>)> =
                Vec::with_capacity(prepared.len());
            let mut backup_count = 0_usize;

            for (dst_path, _root, target_mode, _bytes, rel) in &prepared {
                match crate::fs_safe::read_bytes_bounded_strict(
                    dst_path,
                    MAX_BUNDLE_SINGLE_FILE_BYTES as usize,
                    true,
                ) {
                    Ok(old_bytes) => {
                        let orig_mode = fs::symlink_metadata(dst_path)
                            .map(|m| m.permissions().mode() & 0o777)
                            .unwrap_or(*target_mode);
                        let spec_id = format!("bundle_import.{}", rel.replace('/', "_"));
                        create_config_backup_bytes(&roots_owned.backups_root, &spec_id, &old_bytes)?;
                        backup_count += 1;
                        rollback.push((dst_path.clone(), orig_mode, Some(old_bytes)));
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        rollback.push((dst_path.clone(), *target_mode, None));
                    }
                    Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                        return Err(SystemOpsError::PermissionDenied(e.to_string()));
                    }
                    Err(e) => return Err(SystemOpsError::Io(e)),
                }
            }

            // Commit all imported files atomically; roll back all prior writes if any step fails.
            let mut imported_files = Vec::with_capacity(prepared.len());
            for (idx, (dst_path, base_root, mode, bytes, rel)) in prepared.iter().enumerate() {
                if let Err(err) = ensure_no_symlink_components_under(base_root, dst_path)
                    .and_then(|()| {
                        atomic_write_bytes_strict(dst_path, bytes, *mode, true)
                            .map_err(SystemOpsError::Io)
                    })
                {
                    for (rb_path, rb_mode, prev_opt) in rollback.iter().take(idx).rev() {
                        match prev_opt {
                            Some(prev_bytes) => {
                                let _ =
                                    atomic_write_bytes_strict(rb_path, prev_bytes, *rb_mode, true);
                            }
                            None => {
                                let _ = fs::remove_file(rb_path);
                            }
                        }
                    }
                    return Err(err);
                }
                imported_files.push(rel.clone());
            }

            Ok(PortableBundleImportOutcome {
                imported_files,
                backup_count,
                kdl_validated,
            })
        })
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))?;

    drop(stage_extract);
    apply_res
}
