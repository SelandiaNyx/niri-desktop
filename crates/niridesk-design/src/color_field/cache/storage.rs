//! Atomic, symlink-rejecting disk storage for cached [`ColorFieldFrame`] JSON entries.
//!
//! ## What This Module Owns
//! - [`read_cached_frame`]: opens cache files with `O_NOFOLLOW | O_NONBLOCK`, enforces regular-file
//!   type and [`MAX_CACHE_JSON_BYTES`] (64 KiB) ceiling, and decodes via `codec`.
//! - [`write_cached_frame_atomic`]: rejects symlinked cache directory or target file, enforces
//!   `0o700` directory / `0o600` temp-file permissions via `create_new(true)` + `O_NOFOLLOW`,
//!   calls `sync_all`, and atomically renames into place.
//! - [`next_tmp_seq`]: process-local monotonic counter guaranteeing unique temporary filenames.
//!
//! ## What This Module Does NOT Own
//! - JSON schema encoding/decoding (owned by `codec`).
//! - Image hashing or cache directory resolution (owned by `sha256` and parent facade).
//!
//! ## Security & Fault-Isolation Boundaries
//! - Refuses symlinks on both reads (`O_NOFOLLOW`) and writes (`symlink_metadata` + `O_NOFOLLOW`)
//!   to prevent arbitrary file overwrite or reading unintended paths.
//! - Cleans up its temporary file on write/sync/rename failure so partial entries are never left
//!   behind or observed by concurrent readers.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::super::quantize::ColorFieldFrame;
use super::codec::{decode_cache_json, encode_cache_json};

/// Safety ceiling for reading a cached JSON entry (64 KiB).
pub(super) const MAX_CACHE_JSON_BYTES: u64 = 64 * 1024;

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Return a monotonically increasing sequence number for temporary cache/test filenames.
pub(super) fn next_tmp_seq() -> u64 {
    CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn read_cached_frame(path: &Path) -> Option<ColorFieldFrame> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_CACHE_JSON_BYTES {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_CACHE_JSON_BYTES as usize));
    file.take(MAX_CACHE_JSON_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > MAX_CACHE_JSON_BYTES {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    decode_cache_json(&text)
}

pub(super) fn write_cached_frame_atomic(
    cache_dir: &Path,
    target_file: &Path,
    frame: &ColorFieldFrame,
) -> std::io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(cache_dir)
        && meta.file_type().is_symlink()
    {
        return Ok(());
    }
    fs::create_dir_all(cache_dir)?;
    let dir_fd = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(cache_dir)
    {
        Ok(f) => f,
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => return Ok(()),
        Err(err) => return Err(err),
    };
    let _ = dir_fd.set_permissions(fs::Permissions::from_mode(0o700));
    if let Ok(meta) = fs::symlink_metadata(target_file)
        && meta.file_type().is_symlink()
    {
        return Ok(());
    }

    let payload = encode_cache_json(frame);
    let seq = next_tmp_seq();
    let tmp_path = cache_dir.join(format!(".color-cache-{}-{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp_path)?;
    if let Err(err) = file
        .write_all(payload.as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, target_file) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    let _ = dir_fd.sync_all();
    Ok(())
}
