//! Tar-Slip, symlink, and gzip-bomb guards for portable `.tar.gz` migration bundles.
//!
//! - **What this file owns**: `O_NOFOLLOW` archive opening, bounded gzip stream extraction
//!   into a `0o700` staging directory, strict archive path normalization, `tar -tzf`/`-tzvf`
//!   validation, and recursive post-extraction filesystem verification.
//! - **Explicitly does NOT touch**: Manifest schema/SHA-256 checks or target config mutation
//!   (`staged_apply.rs`).
//! - **Safety invariants**: Refuses symlinks via `O_NOFOLLOW` (no `canonicalize` TOCTOU),
//!   caps both compressed input and decompressed tar stream bytes to block gzip bombs,
//!   rejects `CurDir`/`ParentDir`/absolute/control-char paths, and writes extracted files
//!   exclusively with `O_NOFOLLOW | create_new` at mode `0o600`.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path};

use flate2::read::GzDecoder;

use super::super::bundle_export::{is_allowlisted_parent_dir, is_portable_bundle_allowlisted};
use super::super::{
    BUNDLE_MANIFEST_FILENAME, MAX_BUNDLE_ARCHIVE_BYTES, MAX_BUNDLE_ENTRIES,
    MAX_BUNDLE_SINGLE_FILE_BYTES, MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES,
};
use crate::http_client::is_bidi_format_char;
use crate::system_ops::SystemOpsError;

/// Ceiling on the total decompressed tar byte stream (32 MiB payload + 4 MiB header/padding
/// headroom) so crafted gzip bombs are stopped before `tar::Archive::entries()` allocates or spins.
const MAX_BUNDLE_DECOMPRESSED_STREAM_BYTES: u64 =
    MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES + 4 * 1024 * 1024;

pub(in crate::arch_mirrors_bundle) fn normalize_bundle_entry_path(raw: &str, is_dir: bool) -> Result<String, SystemOpsError> {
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
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected unsafe archive entry path: {raw:?}"
        )));
    }
    if trimmed.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected traversal, empty, or '.' component in archive entry: {raw:?}"
        )));
    }
    if Path::new(trimmed).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir
        )
    }) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected traversal or '.' component in archive entry: {raw:?}"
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
        || raw_path
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected unsafe archive entry path: {raw_path:?}"
        )));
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
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected traversal, empty, or '.' component in archive entry: {raw_path:?}"
        )));
    }
    if Path::new(raw_path).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir
        )
    }) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "tar-slip guard rejected traversal or '.' component in archive entry: {raw_path:?}"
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

/// Open a bundle archive without following symlinks (`O_NOFOLLOW`) or blocking on FIFOs
/// (`O_NONBLOCK`) and verify it is a size-bounded regular file on the open file descriptor.
fn open_archive_strict_nofollow(archive_path: &Path) -> Result<fs::File, SystemOpsError> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(archive_path)
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                SystemOpsError::Validation(format!(
                    "bundle archive does not exist: {}",
                    archive_path.display()
                ))
            } else if e.raw_os_error() == Some(libc::ELOOP) {
                SystemOpsError::PermissionDenied(format!(
                    "bundle archive must be a regular non-symlink file: {}",
                    archive_path.display()
                ))
            } else {
                SystemOpsError::Io(e)
            }
        })?;

    let meta = file.metadata().map_err(SystemOpsError::Io)?;
    if !meta.is_file() {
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
    Ok(file)
}

pub(super) fn extract_archive_pure_rust(
    archive_path: &Path,
    stage_root: &Path,
) -> Result<Vec<(String, u64)>, SystemOpsError> {
    let file = open_archive_strict_nofollow(archive_path)?;
    let bounded_file = file.take(MAX_BUNDLE_ARCHIVE_BYTES.saturating_add(1));
    let gz = GzDecoder::new(bounded_file);
    let bounded_gz = gz.take(MAX_BUNDLE_DECOMPRESSED_STREAM_BYTES.saturating_add(1));
    let mut archive = tar::Archive::new(bounded_gz);
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_unpack_xattrs(false);

    let mut seen: HashSet<String> = HashSet::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut has_manifest = false;
    let mut total_uncompressed: u64 = 0;
    let mut entry_count: usize = 0;

    {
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
            let raw_path = entry.path().map_err(|e| {
                SystemOpsError::PermissionDenied(format!("invalid tar entry path: {e}"))
            })?;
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
            let remaining_total =
                MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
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
            if buf.len() as u64 != declared_size {
                return Err(SystemOpsError::Validation(format!(
                    "archive member '{norm}' size mismatch (truncated or corrupt tar)"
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
            out_file.write_all(&buf)?;
            out_file.sync_all()?;

            if norm == BUNDLE_MANIFEST_FILENAME {
                has_manifest = true;
            } else {
                files.push((norm, buf.len() as u64));
            }
        }
    }

    if archive.into_inner().limit() == 0 {
        return Err(SystemOpsError::Validation(
            "portable bundle decompressed stream exceeded safety ceiling".into(),
        ));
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

pub(super) fn verify_extracted_tree_recursive(base: &Path, dir: &Path) -> Result<(), SystemOpsError> {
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
