//! Validate archive names without resolving them on disk. The legacy textual
//! listing parser remains a diagnostic only. The import always verifies raw
//! header bytes, padding, manifest and gzip termination in memory.

use super::super::bundle_export::{is_allowlisted_parent_dir, is_portable_bundle_allowlisted};
use super::super::{
    BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ENTRIES, MAX_BUNDLE_SINGLE_FILE_BYTES,
    MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES,
};
use crate::http_client::is_bidi_format_char;
use crate::system_ops::SystemOpsError;
use std::{
    collections::HashSet,
    path::{Component, Path},
};

pub(in crate::arch_mirrors_bundle) fn normalize_bundle_entry_path(
    raw: &str,
    is_dir: bool,
) -> Result<String, SystemOpsError> {
    let stripped = raw.strip_prefix("./").unwrap_or(raw);
    let trimmed = if is_dir {
        stripped.strip_suffix('/').unwrap_or(stripped)
    } else {
        stripped
    };
    if raw == "./" && is_dir {
        return Ok(String::new());
    }
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(SystemOpsError::PermissionDenied(
            "tar-slip guard rejected unsafe archive entry path".into(),
        ));
    }
    if trimmed
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(SystemOpsError::PermissionDenied(
            "tar-slip guard rejected traversal, empty, or '.' component in archive entry".into(),
        ));
    }
    if Path::new(trimmed).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir
        )
    }) {
        return Err(SystemOpsError::PermissionDenied(
            "tar-slip guard rejected traversal or '.' component in archive entry".into(),
        ));
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_single_tar_path(raw_path: &str, is_dir: bool) -> Result<(), SystemOpsError> {
    if raw_path.is_empty()
        || raw_path.starts_with('/')
        || raw_path.starts_with("./")
        || raw_path.contains('\\')
        || raw_path.contains('\0')
        || raw_path
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(SystemOpsError::PermissionDenied(
            "tar-slip guard rejected unsafe archive entry path".into(),
        ));
    }
    let seg_check = if is_dir {
        raw_path.trim_end_matches('/')
    } else {
        raw_path
    };
    if seg_check
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(SystemOpsError::PermissionDenied(
            "tar-slip guard rejected traversal, empty, or '.' component in archive entry".into(),
        ));
    }
    if Path::new(raw_path).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir
        )
    }) {
        return Err(SystemOpsError::PermissionDenied(
            "tar-slip guard rejected traversal or '.' component in archive entry".into(),
        ));
    }

    if is_dir {
        if is_allowlisted_parent_dir(raw_path) || raw_path.trim_end_matches('/') == "profiles" {
            return Ok(());
        }
        return Err(SystemOpsError::PermissionDenied(
            "archive directory outside portable allowlist".into(),
        ));
    }

    if raw_path == BUNDLE_MANIFEST_FILENAME
        || is_portable_bundle_allowlisted(raw_path).is_some()
        || super::super::PortableScope::of(raw_path, 2).is_some()
    {
        return Ok(());
    }

    Err(SystemOpsError::PermissionDenied(
        "archive entry outside portable allowlist".into(),
    ))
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
                    return Err(SystemOpsError::PermissionDenied(
                        "tar-slip guard rejected mismatched or linked entry".into(),
                    ));
                }
                let size: u64 = size_s
                    .parse()
                    .map_err(|_| SystemOpsError::Validation("invalid file size in tar".into()))?;
                if size > MAX_BUNDLE_SINGLE_FILE_BYTES {
                    return Err(SystemOpsError::Validation(format!(
                        "bundled file exceeds {MAX_BUNDLE_SINGLE_FILE_BYTES} bytes"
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
                    return Err(SystemOpsError::Validation("duplicate archive entry".into()));
                }
                if *raw_name == BUNDLE_MANIFEST_FILENAME {
                    has_manifest = true;
                } else {
                    files.push((raw_name.to_string(), size));
                }
            }
            'd' => {
                if rest_name != *raw_name {
                    return Err(SystemOpsError::PermissionDenied(
                        "tar-slip guard rejected malformed directory entry".into(),
                    ));
                }
                validate_single_tar_path(raw_name, true)?;
            }
            'l' | 'h' => {
                return Err(SystemOpsError::PermissionDenied(
                    "tar-slip guard rejected symlink or hardlink entry".into(),
                ));
            }
            _ => {
                return Err(SystemOpsError::PermissionDenied(
                    "tar-slip guard rejected special non-regular archive entry".into(),
                ));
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
