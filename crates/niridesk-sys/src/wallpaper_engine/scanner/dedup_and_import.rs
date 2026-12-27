//! Steam library discovery (`libraryfolders.vdf`), streaming SHA-256 content fingerprinting,
//! local wallpaper deduplication, and atomic import into `~/Pictures/Wallpapers`.
//!
//! - **What this file owns**: VDF parsing, fixed 64 KiB buffer hashing, byte-equality checks,
//!   duplicate preview/removal, and deduplicated atomic import.
//! - **Explicitly does NOT touch**: Workshop `project.json` parsing or library sorting
//!   (`library_scan.rs`).

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::library_scan::is_bidi_or_format_char;
use super::models::{FULL_SHA256_MAX_BYTES, LARGE_SAMPLE_BYTES};
use crate::db::Sha256Hasher;
use crate::wallpaper_engine::{IMAGE_EXTENSIONS, VIDEO_EXTENSIONS, WallpaperError};

const MAX_VDF_LIBRARY_PATHS: usize = 64;
const MAX_VDF_PATH_BYTES: usize = 4096;
const MAX_LOCAL_DEDUP_FILES: usize = 10_000;
const MAX_LOCAL_DEDUP_DIRS: usize = 6_000;
const MAX_LOCAL_DIR_ENTRIES: usize = 16_384;
const MAX_IMPORT_SUFFIX: u32 = 10_000;

/// Discover Steam root & secondary SteamLibrary folders from `libraryfolders.vdf`.
pub fn discover_steam_libraries(home_dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = home_dir
        .map(Path::to_path_buf)
        .or_else(|| crate::fs_safe::resolve_home_dir_trusted().ok())
    else {
        return Vec::new();
    };

    let defaults = [home.join(".local/share/Steam"), home.join(".steam/steam")];
    let mut libs = Vec::new();

    for root in &defaults {
        if root.is_dir() {
            let resolved = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            if !libs.contains(&resolved) {
                libs.push(resolved);
            }
        }
        let vdf_path = root.join("steamapps/libraryfolders.vdf");
        if let Ok(vdf_text) =
            crate::fs_safe::read_string_bounded_strict(&vdf_path, 2 * 1024 * 1024, false)
        {
            for extracted in parse_vdf_library_paths(&vdf_text) {
                let p = PathBuf::from(extracted);
                if p.is_dir() {
                    let resolved = fs::canonicalize(&p).unwrap_or(p);
                    if !libs.contains(&resolved) {
                        libs.push(resolved);
                    }
                }
            }
        }
    }

    libs
}

/// Extract `"path" "/mnt/games/SteamLibrary"` entries from Valve KeyValues VDF text.
pub fn parse_vdf_library_paths(vdf_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in vdf_text.lines() {
        if out.len() >= MAX_VDF_LIBRARY_PATHS {
            break;
        }
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("\"path\"") else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('"') {
            continue;
        }
        let mut val = String::new();
        let mut chars = rest[1..].chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    val.push(escaped);
                }
            } else if ch == '"' {
                closed = true;
                break;
            } else {
                val.push(ch);
            }
            if val.len() > MAX_VDF_PATH_BYTES {
                break;
            }
        }
        if closed
            && val.starts_with('/')
            && val.len() <= MAX_VDF_PATH_BYTES
            && !val
                .chars()
                .any(|c| c.is_control() || is_bidi_or_format_char(c))
            && !out.contains(&val)
        {
            out.push(val);
        }
    }
    out
}

/// Strictly fixed local wallpaper root directory (`~/Pictures/Wallpapers`).
pub fn default_local_wallpapers_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join("Pictures/Wallpapers"))
        .unwrap_or_else(|| PathBuf::from("Pictures/Wallpapers"))
}

fn is_supported_media_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&lower.as_str()) || VIDEO_EXTENSIONS.contains(&lower.as_str())
}

fn open_regular_file_nofollow(path: &Path) -> io::Result<(fs::File, u64)> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    Ok((f, meta.len()))
}

/// Compute a content SHA-256 fingerprint for deduplication using a fixed 64 KiB streaming buffer
/// (full SHA-256 for files `<= 64 MiB`; length + head 1 MiB + tail 1 MiB SHA-256 for huge videos `> 64 MiB`).
pub(crate) fn file_content_fingerprint_sha256(path: &Path) -> io::Result<(u64, String, bool)> {
    let (mut f, len) = open_regular_file_nofollow(path)?;
    let mut chunk = [0_u8; 64 * 1024];

    if len <= FULL_SHA256_MAX_BYTES {
        let mut hasher = Sha256Hasher::new();
        loop {
            let n = f.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk[..n]);
        }
        return Ok((len, hasher.finalize_hex(), true));
    }

    let mut hasher = Sha256Hasher::new();
    hasher.update(&len.to_le_bytes());
    let mut remain_head = LARGE_SAMPLE_BYTES;
    while remain_head > 0 {
        let want = remain_head.min(chunk.len());
        let n = f.read(&mut chunk[..want])?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
        remain_head -= n;
    }
    if len > LARGE_SAMPLE_BYTES as u64 {
        f.seek(SeekFrom::End(-(LARGE_SAMPLE_BYTES as i64)))?;
        let mut remain_tail = LARGE_SAMPLE_BYTES;
        while remain_tail > 0 {
            let want = remain_tail.min(chunk.len());
            let n = f.read(&mut chunk[..want])?;
            if n == 0 {
                break;
            }
            hasher.update(&chunk[..n]);
            remain_tail -= n;
        }
    }
    Ok((len, format!("large:{}", hasher.finalize_hex()), false))
}

fn files_byte_equal(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut fa, len_a) = open_regular_file_nofollow(a)?;
    let (mut fb, len_b) = open_regular_file_nofollow(b)?;
    if len_a != len_b {
        return Ok(false);
    }
    let mut ba = vec![0_u8; 256 * 1024];
    let mut bb = vec![0_u8; 256 * 1024];
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
        if ba[..na] != bb[..nb] {
            return Ok(false);
        }
    }
}

fn collect_local_media_files_sorted(
    dir: &Path,
    depth: usize,
    visited_dirs: &mut usize,
    out: &mut Vec<PathBuf>,
) {
    if depth > 3
        || *visited_dirs >= MAX_LOCAL_DEDUP_DIRS
        || out.len() >= MAX_LOCAL_DEDUP_FILES
        || !dir.is_dir()
    {
        return;
    }
    if depth > 0 && fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return;
    }
    *visited_dirs += 1;
    if fs::symlink_metadata(dir.join("project.json")).is_ok_and(|m| m.is_file()) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().take(MAX_LOCAL_DIR_ENTRIES).collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        if *visited_dirs >= MAX_LOCAL_DEDUP_DIRS || out.len() >= MAX_LOCAL_DEDUP_FILES {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with('.'))
        {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_local_media_files_sorted(&path, depth + 1, visited_dirs, out);
        } else if ft.is_file() && is_supported_media_extension(&path) {
            out.push(path);
        }
    }
}

fn scan_local_wallpaper_duplicates(dir: &Path) -> Vec<(PathBuf, u64)> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut visited_dirs = 0_usize;
    let mut files = Vec::new();
    collect_local_media_files_sorted(dir, 0, &mut visited_dirs, &mut files);
    files.sort();

    let mut seen: HashMap<(u64, String), Vec<PathBuf>> = HashMap::new();
    let mut duplicates = Vec::new();
    for path in files {
        let Ok((len, fp, exact_hash)) = file_content_fingerprint_sha256(&path) else {
            continue;
        };
        let key = (len, fp);
        let is_dup = if let Some(existing_list) = seen.get(&key) {
            if exact_hash {
                true
            } else {
                existing_list
                    .iter()
                    .any(|prev| files_byte_equal(prev, &path).unwrap_or(false))
            }
        } else {
            false
        };
        if is_dup {
            duplicates.push((path, len));
        } else {
            seen.entry(key).or_default().push(path);
        }
    }
    duplicates
}

/// Preview exact duplicate media files inside `dir` using SHA-256 content hashes (keeping the
/// lexicographically first file for every identical payload) without modifying any files.
pub fn find_local_wallpaper_duplicates(dir: &Path) -> Result<Vec<(PathBuf, u64)>, WallpaperError> {
    Ok(scan_local_wallpaper_duplicates(dir))
}

/// Remove exact duplicate media files inside `dir` using SHA-256 content hashes (keeping the
/// lexicographically first file for every identical payload). Returns the number removed.
pub fn deduplicate_local_wallpapers_dir(dir: &Path) -> Result<usize, WallpaperError> {
    let duplicates = scan_local_wallpaper_duplicates(dir);
    let mut removed = 0_usize;
    for (path, _size) in duplicates {
        fs::remove_file(&path)?;
        removed += 1;
    }
    Ok(removed)
}

/// Import a standalone image or video file into the strictly fixed `~/Pictures/Wallpapers`
/// directory, deduplicating by SHA-256 content hash.
///
/// Returns `(dest_path, true)` when newly copied, or `(existing_path, false)` when `src` is
/// already inside `~/Pictures/Wallpapers` or matches an existing file byte-for-byte.
pub fn import_file_to_local_wallpapers_dir(src: &Path) -> Result<(PathBuf, bool), WallpaperError> {
    import_file_to_wallpapers_dir(src, &default_local_wallpapers_dir())
}

pub(crate) fn import_file_to_wallpapers_dir(
    src: &Path,
    dest_dir: &Path,
) -> Result<(PathBuf, bool), WallpaperError> {
    if !src.is_file() {
        return Err(WallpaperError::InvalidConfig(format!(
            "source wallpaper file does not exist: {}",
            src.display()
        )));
    }
    if !is_supported_media_extension(src) {
        return Err(WallpaperError::InvalidConfig(format!(
            "unsupported wallpaper file extension: {}",
            src.display()
        )));
    }
    fs::create_dir_all(dest_dir)?;
    let dest_root_canon = fs::canonicalize(dest_dir).unwrap_or_else(|_| dest_dir.to_path_buf());
    let src_canon = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    if src_canon.starts_with(&dest_root_canon) {
        return Ok((src_canon, false));
    }

    let (src_len, src_fp, src_exact) = file_content_fingerprint_sha256(&src_canon)?;
    let mut visited_dirs = 0_usize;
    let mut existing = Vec::new();
    collect_local_media_files_sorted(&dest_root_canon, 0, &mut visited_dirs, &mut existing);
    existing.sort();
    for cand in existing {
        let Ok(meta) = fs::symlink_metadata(&cand) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() != src_len {
            continue;
        }
        let Ok((_, cand_fp, _)) = file_content_fingerprint_sha256(&cand) else {
            continue;
        };
        if cand_fp == src_fp && (src_exact || files_byte_equal(&cand, &src_canon).unwrap_or(false))
        {
            return Ok((cand, false));
        }
    }

    let raw_name = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper.png");
    let cleaned_name: String = raw_name
        .chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_format_char(c) && c != '/' && c != '\\')
        .collect();
    let orig_name = if !cleaned_name.is_empty()
        && !cleaned_name.starts_with('.')
        && cleaned_name != ".."
    {
        cleaned_name.as_str()
    } else {
        "wallpaper.png"
    };
    let stem = Path::new(orig_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("wallpaper");
    let ext = Path::new(orig_name)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("png");

    let mut target = dest_root_canon.join(orig_name);
    if target.exists() {
        let mut found = false;
        for suffix in 2..=MAX_IMPORT_SUFFIX {
            let candidate = dest_root_canon.join(format!("{stem}-{suffix}.{ext}"));
            if !candidate.exists() {
                target = candidate;
                found = true;
                break;
            }
        }
        if !found {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "too many colliding wallpaper filenames in destination directory",
            )));
        }
    }

    static IMPORT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = IMPORT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dest_root_canon.join(format!(
        ".niridesk-import-{}-{nonce}-{seq}.tmp",
        std::process::id()
    ));
    let (mut src_file, _) = open_regular_file_nofollow(&src_canon)?;
    let mut dst_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    if let Err(err) = io::copy(&mut src_file, &mut dst_file)
        .and_then(|_| dst_file.flush())
        .and_then(|()| dst_file.sync_all())
    {
        drop(dst_file);
        let _ = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err));
    }
    drop(dst_file);
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err));
    }
    Ok((target, true))
}
