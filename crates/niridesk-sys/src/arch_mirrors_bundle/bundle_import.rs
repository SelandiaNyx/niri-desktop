//! Tar-Slip-proof portable `.tar.gz` migration bundle validator, staged previewer,
//! and transactional importer (`niri validate -c` gated inside a `0o700` staging directory).

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;

use crate::db::sha256_hex;
use crate::niri::validate_niri_config;
use crate::system_ops::{
    SystemOpsError, atomic_write_file, command_in_path, copy_kdl_tree, create_config_backup_bytes,
    create_unique_stage_dir,
};
use super::bundle_export::{
    PortableBundleImportOutcome, PortableBundleManifest, PortableBundlePreview,
    PortableBundlePreviewEntry, PortableBundleRoots, ensure_no_symlink_components_under,
    is_allowlisted_parent_dir, is_portable_bundle_allowlisted,
};
use super::user_env_dropin::{
    unquote_systemd_env_value, validate_env_value, validate_posix_env_key,
};
use super::{
    BUNDLE_FORMAT_VERSION, BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ARCHIVE_BYTES, MAX_BUNDLE_ENTRIES,
    MAX_BUNDLE_SINGLE_FILE_BYTES, MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES,
};

fn normalize_bundle_entry_path(raw: &str, is_dir: bool) -> Result<String, SystemOpsError> {
    let stripped = raw.strip_prefix("./").unwrap_or(raw);
    let trimmed = if is_dir {
        stripped.trim_end_matches('/')
    } else {
        stripped
    };
    if trimmed.is_empty() && is_dir {
        return Ok(String::new());
    }
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected unsafe archive entry path: {raw:?}"
        )));
    }
    if Path::new(trimmed)
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected '..' or root traversal in archive entry: {raw:?}"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_single_tar_path(raw_path: &str, is_dir: bool) -> Result<(), SystemOpsError> {
    if raw_path.is_empty()
        || raw_path.starts_with('/')
        || raw_path.starts_with("./")
        || raw_path.contains('\\')
        || raw_path.contains('\0')
        || raw_path.chars().any(char::is_control)
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected unsafe archive entry path: {raw_path:?}"
        )));
    }
    if Path::new(raw_path)
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected '..' or root traversal in archive entry: {raw_path:?}"
        )));
    }

    if is_dir {
        if is_allowlisted_parent_dir(raw_path) {
            return Ok(());
        }
        return Err(SystemOpsError::PermissionDenied(format!(
            "archive directory outside portable allowlist: {raw_path:?}"
        )));
    }

    if raw_path == BUNDLE_MANIFEST_FILENAME || is_portable_bundle_allowlisted(raw_path).is_some() {
        return Ok(());
    }

    Err(SystemOpsError::PermissionDenied(format!(
        "archive entry outside portable allowlist: {raw_path:?}"
    )))
}

/// Strictly validate `tar -tzf` and `tar -tzvf` (`LC_ALL=C`) outputs for tar-slip traversal,
/// symlinks/hardlinks/special files, gzip bombs, and unallowlisted paths.
///
/// Returns regular file `(archive_path, byte_len)` pairs.
pub fn validate_tar_entry_specs(
    tzf_out: &str,
    tzvf_out: &str,
) -> Result<Vec<(String, u64)>, SystemOpsError> {
    let tzf_lines: Vec<&str> = tzf_out.lines().filter(|l| !l.is_empty()).collect();
    let tzvf_lines: Vec<&str> = tzvf_out.lines().filter(|l| !l.is_empty()).collect();

    if tzf_lines.is_empty() || tzf_lines.len() != tzvf_lines.len() {
        return Err(SystemOpsError::Validation(
            "archive entry table is empty or contains malformed multi-line filenames".into(),
        ));
    }
    if tzf_lines.len() > MAX_BUNDLE_ENTRIES {
        return Err(SystemOpsError::Validation(format!(
            "archive exceeds maximum entry limit ({MAX_BUNDLE_ENTRIES})"
        )));
    }

    let mut files = Vec::new();
    let mut seen_files = HashSet::new();
    let mut total_bytes: u64 = 0;
    let mut has_manifest = false;

    for (raw_name, raw_verbose) in tzf_lines.iter().zip(tzvf_lines.iter()) {
        // Parse GNU `tar -tvf` (`LC_ALL=C`) columns:
        // `<perms> <owner/group> <size> <YYYY-MM-DD> <HH:MM> <name...>`
        let mut iter = raw_verbose.split_whitespace();
        let perms = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing perms)".into())
        })?;
        let _owner = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing owner)".into())
        })?;
        let size_s = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing size)".into())
        })?;
        let _date = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing date)".into())
        })?;
        let _time = iter.next().ok_or_else(|| {
            SystemOpsError::Validation("malformed tar verbose listing (missing time)".into())
        })?;
        let rest_name = iter.collect::<Vec<&str>>().join(" ");

        let kind_ch = perms.chars().next().unwrap_or('?');
        match kind_ch {
            '-' => {
                // Regular file ONLY: `tar -tzf` name MUST match verbose tail exactly (no ` -> ` or ` link to `).
                if rest_name != *raw_name {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "tar-slip guard rejected mismatched or linked entry: {raw_verbose:?}"
                    )));
                }
                let size: u64 = size_s.parse().map_err(|_| {
                    SystemOpsError::Validation(format!("invalid file size in tar: {size_s:?}"))
                })?;
                if size > MAX_BUNDLE_SINGLE_FILE_BYTES {
                    return Err(SystemOpsError::Validation(format!(
                        "bundled file '{raw_name}' exceeds {MAX_BUNDLE_SINGLE_FILE_BYTES} bytes"
                    )));
                }
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES {
                    return Err(SystemOpsError::Validation(format!(
                        "bundle exceeds total uncompressed limit ({MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES} bytes)"
                    )));
                }
                validate_single_tar_path(raw_name, false)?;
                if !seen_files.insert(raw_name.to_string()) {
                    return Err(SystemOpsError::Validation(format!(
                        "duplicate archive entry '{raw_name}'"
                    )));
                }
                if *raw_name == BUNDLE_MANIFEST_FILENAME {
                    has_manifest = true;
                } else {
                    files.push((raw_name.to_string(), size));
                }
            }
            'd' => {
                if rest_name != *raw_name {
                    return Err(SystemOpsError::PermissionDenied(format!(
                        "tar-slip guard rejected malformed directory entry: {raw_verbose:?}"
                    )));
                }
                validate_single_tar_path(raw_name, true)?;
            }
            'l' | 'h' => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "tar-slip guard rejected symlink or hardlink entry: {raw_verbose:?}"
                )));
            }
            _ => {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "tar-slip guard rejected special non-regular archive entry: {raw_verbose:?}"
                )));
            }
        }
    }

    if !has_manifest {
        return Err(SystemOpsError::Validation(
            "archive is missing niridesk-bundle.json manifest".into(),
        ));
    }
    if files.is_empty() {
        return Err(SystemOpsError::Validation(
            "bundle contains zero portable configuration files".into(),
        ));
    }

    Ok(files)
}

fn extract_archive_pure_rust(
    archive_path: &Path,
    stage_root: &Path,
) -> Result<Vec<(String, u64)>, SystemOpsError> {
    let file = fs::File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_unpack_xattrs(false);

    let mut seen: HashSet<String> = HashSet::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut has_manifest = false;
    let mut total_uncompressed: u64 = 0;
    let mut entry_count: usize = 0;

    let entries = archive
        .entries()
        .map_err(|e| SystemOpsError::Validation(format!("corrupt tar.gz archive: {e}")))?;

    for entry_res in entries {
        entry_count += 1;
        if entry_count > MAX_BUNDLE_ENTRIES {
            return Err(SystemOpsError::Validation(format!(
                "bundle archive exceeds {MAX_BUNDLE_ENTRIES} entry limit"
            )));
        }
        let mut entry = entry_res
            .map_err(|e| SystemOpsError::Validation(format!("corrupt tar entry: {e}")))?;
        let entry_type = entry.header().entry_type();
        let raw_path = entry
            .path()
            .map_err(|e| SystemOpsError::PermissionDenied(format!("invalid tar entry path: {e}")))?;
        let raw_str = raw_path.to_string_lossy().into_owned();
        if raw_str.contains('\0') {
            return Err(SystemOpsError::PermissionDenied(
                "tar-slip guard rejected NUL byte in entry path".into(),
            ));
        }

        if entry_type.is_dir() {
            let norm = normalize_bundle_entry_path(&raw_str, true).map_err(|_| {
                SystemOpsError::PermissionDenied(format!("unsafe directory entry: {raw_str}"))
            })?;
            if !norm.is_empty() && !is_allowlisted_parent_dir(&norm) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "tar-slip guard rejected non-allowlisted directory '{norm}'"
                )));
            }
            continue;
        }
        if !entry_type.is_file() {
            return Err(SystemOpsError::PermissionDenied(format!(
                "tar-slip guard rejected non-regular archive entry '{raw_str}'"
            )));
        }

        let norm = normalize_bundle_entry_path(&raw_str, false)?;
        if norm.is_empty() {
            return Err(SystemOpsError::PermissionDenied(
                "tar-slip guard rejected empty member path".into(),
            ));
        }
        if norm != BUNDLE_MANIFEST_FILENAME && is_portable_bundle_allowlisted(&norm).is_none() {
            return Err(SystemOpsError::PermissionDenied(format!(
                "tar-slip guard rejected non-allowlisted member '{norm}'"
            )));
        }
        if !seen.insert(norm.clone()) {
            return Err(SystemOpsError::Validation(format!(
                "duplicate member '{norm}' in portable bundle"
            )));
        }

        let declared_size = entry.header().size().unwrap_or(u64::MAX);
        if declared_size > MAX_BUNDLE_SINGLE_FILE_BYTES {
            return Err(SystemOpsError::Validation(format!(
                "archive member '{norm}' exceeds {MAX_BUNDLE_SINGLE_FILE_BYTES} byte limit"
            )));
        }
        let remaining_total = MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let read_cap = MAX_BUNDLE_SINGLE_FILE_BYTES.min(remaining_total);
        let mut buf = Vec::new();
        entry
            .by_ref()
            .take(read_cap.saturating_add(1))
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > read_cap {
            return Err(SystemOpsError::Validation(format!(
                "archive member '{norm}' exceeded uncompressed size safety cap"
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(buf.len() as u64);

        let dest_path = stage_root.join(&norm);
        if let Some(parent) = dest_path.parent() {
            let mut db = fs::DirBuilder::new();
            db.recursive(true).mode(0o700);
            db.create(parent)?;
        }
        let mut out_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&dest_path)?;
        std::io::Write::write_all(&mut out_file, &buf)?;
        out_file.sync_all()?;

        if norm == BUNDLE_MANIFEST_FILENAME {
            has_manifest = true;
        } else {
            files.push((norm, buf.len() as u64));
        }
    }

    if !has_manifest {
        return Err(SystemOpsError::Validation(
            "archive is missing niridesk-bundle.json manifest".into(),
        ));
    }
    if files.is_empty() {
        return Err(SystemOpsError::Validation(
            "bundle contains zero portable configuration files".into(),
        ));
    }
    Ok(files)
}

fn verify_archive_file_metadata(archive_path: &Path) -> Result<(), SystemOpsError> {
    let meta = fs::symlink_metadata(archive_path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            SystemOpsError::Validation(format!(
                "bundle archive does not exist: {}",
                archive_path.display()
            ))
        } else {
            SystemOpsError::Io(e)
        }
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "bundle archive must be a regular non-symlink file: {}",
            archive_path.display()
        )));
    }
    if meta.len() > MAX_BUNDLE_ARCHIVE_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "bundle archive exceeds {MAX_BUNDLE_ARCHIVE_BYTES} byte limit"
        )));
    }
    Ok(())
}

async fn inspect_and_extract_bundle_staged(
    archive_path: &Path,
) -> Result<(crate::system_ops::TempStageDir, Vec<(String, u64)>, PortableBundleManifest), SystemOpsError>
{
    verify_archive_file_metadata(archive_path)?;

    let canon_archive = fs::canonicalize(archive_path).map_err(SystemOpsError::Io)?;
    let stage = tokio::task::spawn_blocking(|| create_unique_stage_dir("niridesk-bundle-stage"))
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let stage_extract_root = stage.0.clone();
    let regular_entries = tokio::task::spawn_blocking(move || {
        extract_archive_pure_rust(&canon_archive, &stage_extract_root)
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    // Post-extraction filesystem verification inside `0o700` staging tree:
    // verify zero symlinks on disk, manifest integrity, SHA-256 digests, and config syntax.
    let stage_root = stage.0.clone();
    let entries_clone = regular_entries.clone();
    let manifest = tokio::task::spawn_blocking(move || -> Result<PortableBundleManifest, SystemOpsError> {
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

        let digest_map: std::collections::HashMap<&str, &str> = manifest
            .files
            .iter()
            .map(|f| (f.archive_path.as_str(), f.sha256.as_str()))
            .collect();

        // Fail closed: EVERY non-manifest file extracted from the archive MUST appear in
        // `manifest.files` with a matching SHA-256 digest, and no orphan manifest entry may remain.
        let mut seen_manifest_paths = std::collections::HashSet::with_capacity(entries_clone.len());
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
            let Some(&expected_sha) = digest_map.get(rel.as_str()) else {
                return Err(SystemOpsError::Validation(format!(
                    "archive member '{rel}' is missing from manifest.files"
                )));
            };
            seen_manifest_paths.insert(rel.as_str());
            if sha256_hex(&bytes) != expected_sha {
                return Err(SystemOpsError::Validation(format!(
                    "SHA-256 checksum mismatch for '{rel}' in portable bundle"
                )));
            }

            if rel == "config/zed/settings.json" {
                let text = std::str::from_utf8(&bytes).map_err(|_| {
                    SystemOpsError::Validation("config/zed/settings.json must be valid UTF-8".into())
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
                    SystemOpsError::Validation("61-niridesk-user-env.conf must be valid UTF-8".into())
                })?;
                for line in text.lines() {
                    let t = line.trim();
                    if t.is_empty() || t.starts_with('#') {
                        continue;
                    }
                    let (k, v) = t.split_once('=').ok_or_else(|| {
                        SystemOpsError::Validation("invalid assignment in 61-niridesk-user-env.conf".into())
                    })?;
                    validate_posix_env_key(k)?;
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

fn verify_extracted_tree_recursive(base: &Path, dir: &Path) -> Result<(), SystemOpsError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(SystemOpsError::PermissionDenied(format!(
                "tar-slip guard detected symlink after extraction: {}",
                path.display()
            )));
        }
        let rel = path
            .strip_prefix(base)
            .map_err(|_| SystemOpsError::PermissionDenied("path escaped staging root".into()))?
            .to_string_lossy()
            .into_owned();
        if meta.is_dir() {
            if !is_allowlisted_parent_dir(&rel) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "unexpected directory in bundle: {rel}"
                )));
            }
            verify_extracted_tree_recursive(base, &path)?;
        } else if meta.is_file() {
            if rel != BUNDLE_MANIFEST_FILENAME && is_portable_bundle_allowlisted(&rel).is_none() {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "unexpected file in bundle: {rel}"
                )));
            }
        } else {
            return Err(SystemOpsError::PermissionDenied(format!(
                "non-regular file in bundle: {rel}"
            )));
        }
    }
    Ok(())
}

/// Preview a portable `.tar.gz` migration bundle using tar-slip-proof `-tzf` + `-tzvf` inspection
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
            .is_some_and(|(dst, _)| dst.exists());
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
/// 1. Validates tar entries against tar-slip, symlinks, and explicit portable allowlist.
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
            move || -> Result<(crate::system_ops::TempStageDir, Vec<PathBuf>), SystemOpsError> {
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
                    atomic_write_file(&dst, &bytes, 0o600)?;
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

    let apply_res = tokio::task::spawn_blocking(move || -> Result<PortableBundleImportOutcome, SystemOpsError> {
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
        let mut rollback: Vec<(PathBuf, u32, Option<Vec<u8>>)> = Vec::with_capacity(prepared.len());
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
        for (idx, (dst_path, _root, mode, bytes, rel)) in prepared.iter().enumerate() {
            if let Err(err) = atomic_write_file(dst_path, bytes, *mode) {
                for (rb_path, rb_mode, prev_opt) in rollback.iter().take(idx).rev() {
                    match prev_opt {
                        Some(prev_bytes) => {
                            let _ = atomic_write_file(rb_path, prev_bytes, *rb_mode);
                        }
                        None => {
                            let _ = fs::remove_file(rb_path);
                        }
                    }
                }
                return Err(SystemOpsError::Io(err));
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

