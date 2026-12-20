//! Local `~/Pictures/Wallpapers` & Steam Workshop `431960` library scanner, SHA-256 content
//! deduplication/import, thumbnail/image dimension sniffer, and Valve `libraryfolders.vdf` parser.
//!
//! - **What this file owns**:
//!   - Media metadata types (`WallpaperItem`, `WallpaperKind`, `WallpaperSource`,
//!     `WallpaperResolution`, `AspectCategory`, `WallpaperBackendsInstalled`,
//!     `WallpaperLibrarySnapshot`).
//!   - Steam library VDF discovery (`discover_steam_libraries`, `parse_vdf_library_paths`).
//!   - Bounded directory traversal (`scan_wallpaper_library`, `scan_wallpaper_roots_isolated`),
//!     Workshop `project.json` project resolution (`parse_workshop_project_dir`) rejecting untrusted
//!     `application` entries and symlink escapes, and standalone media scanning.
//!   - Safe SHA-256 duplicate detection and atomic import into `~/Pictures/Wallpapers`.
//! - **Explicitly does NOT own**: `wallpaper.json` persistence (`state.rs`), interactive
//!   `general.properties` parsing (`scene_props.rs`), occlusion/mute policies (`policies.rs`), or
//!   daemon/process control (`controller.rs`).
//! - **Fault-isolation & safety boundaries**: Rejects symlinked directories/manifests and
//!   `project.json` files >2 MiB; caps library scans (`MAX_LIBRARY_ITEMS`, `MAX_SCAN_VISITED_DIRS`);
//!   streaming 64 KiB buffer avoids reading huge videos completely into memory.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::{Sha256Hasher, sha256_hex, sniff_image_dimensions};

use super::state::WallpaperStateFile;
use super::{
    IMAGE_EXTENSIONS, STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID, VIDEO_EXTENSIONS, WallpaperError,
    command_in_path, read_bounded_project_json, resolve_suite_binary,
};

const MAX_LIBRARY_ITEMS: usize = 1500;
const MAX_SCAN_VISITED_DIRS: usize = 6000;
const FULL_SHA256_MAX_BYTES: u64 = 64 * 1024 * 1024;
const LARGE_SAMPLE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperKind {
    Image,
    Video,
    Scene,
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperSource {
    Local,
    SteamWorkshop,
    WallpaperEngineDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperResolution {
    Uhd4K,
    Qhd2K,
    Fhd1080p,
    Ultrawide,
    Portrait,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectCategory {
    Standard16x9,
    Ultrawide21x9,
    Portrait,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperItem {
    pub id: String,
    pub workshop_id: Option<String>,
    pub title: String,
    pub kind: WallpaperKind,
    pub source: WallpaperSource,
    /// Project folder for Workshop items, or parent folder for standalone files.
    pub canonical_key: String,
    pub project_dir: Option<PathBuf>,
    pub media_path: PathBuf,
    pub preview_path: Option<PathBuf>,
    pub tags: Vec<String>,
    pub resolution: WallpaperResolution,
    pub dimensions: Option<(u32, u32)>,
    pub aspect: AspectCategory,
    pub content_rating: String,
    pub favorite: bool,
    pub file_size_bytes: u64,
    pub modified_unix_secs: u64,
}

impl WallpaperItem {
    /// Best static preview image path for thumbnails or fallback backdrop rendering.
    pub fn effective_preview_image(&self) -> Option<&Path> {
        if let Some(ref p) = self.preview_path
            && p.is_file()
        {
            return Some(p.as_path());
        }
        if self.kind == WallpaperKind::Image && self.media_path.is_file() {
            return Some(self.media_path.as_path());
        }
        self.preview_path.as_deref()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperBackendsInstalled {
    #[serde(default)]
    pub niridesk_wallpaperd: bool,
    #[serde(default)]
    pub niridesk_capture: bool,
    pub mpvpaper: bool,
    pub linux_wallpaperengine: bool,
    pub ffmpeg: bool,
}

/// Forward- and backward-compatible alias for [`WallpaperBackendsInstalled`].
pub type WallpaperToolchain = WallpaperBackendsInstalled;

impl WallpaperBackendsInstalled {
    pub fn detect() -> Self {
        Self {
            niridesk_wallpaperd: resolve_suite_binary("niridesk-wallpaperd").is_some(),
            niridesk_capture: resolve_suite_binary("niridesk-capture").is_some(),
            mpvpaper: command_in_path("mpvpaper"),
            linux_wallpaperengine: command_in_path("linux-wallpaperengine"),
            ffmpeg: command_in_path("ffmpeg"),
        }
    }

    /// Return `true` when any live video wallpaper renderer (`niridesk-wallpaperd` or `mpvpaper`)
    /// is available on this system.
    pub const fn has_video_backend(&self) -> bool {
        self.niridesk_wallpaperd || self.mpvpaper
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperLibrarySnapshot {
    pub items: Vec<WallpaperItem>,
    pub assets_dir: Option<PathBuf>,
    pub backends: WallpaperBackendsInstalled,
    pub scanned_roots: Vec<PathBuf>,
    pub truncated: bool,
}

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
        if let Ok(meta) = fs::metadata(&vdf_path)
            && meta.len() <= 2_000_000
            && let Ok(vdf_text) = fs::read_to_string(&vdf_path)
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
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    val.push(escaped);
                }
            } else if ch == '"' {
                break;
            } else {
                val.push(ch);
            }
        }
        if val.starts_with('/') && !out.contains(&val) {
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

/// Compute a content SHA-256 fingerprint for deduplication using a fixed 64 KiB streaming buffer
/// (full SHA-256 for files `<= 64 MiB`; length + head 1 MiB + tail 1 MiB SHA-256 for huge videos `> 64 MiB`).
pub(crate) fn file_content_fingerprint_sha256(
    path: &Path,
) -> std::io::Result<(u64, String, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let meta = fs::metadata(path)?;
    let len = meta.len();
    let mut f = fs::File::open(path)?;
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

fn files_byte_equal(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut fa = fs::File::open(a)?;
    let mut fb = fs::File::open(b)?;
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

fn collect_local_media_files_sorted(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 3 || !dir.is_dir() {
        return;
    }
    if dir.join("project.json").is_file() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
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
            collect_local_media_files_sorted(&path, depth + 1, out);
        } else if ft.is_file() && is_supported_media_extension(&path) {
            out.push(path);
        }
    }
}

fn scan_local_wallpaper_duplicates(dir: &Path) -> Vec<(PathBuf, u64)> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    collect_local_media_files_sorted(dir, 0, &mut files);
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
    let mut existing = Vec::new();
    collect_local_media_files_sorted(&dest_root_canon, 0, &mut existing);
    existing.sort();
    for cand in existing {
        let Ok(meta) = fs::metadata(&cand) else {
            continue;
        };
        if meta.len() != src_len {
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

    let orig_name = src
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.starts_with('.'))
        .unwrap_or("wallpaper.png");
    let stem = Path::new(orig_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("wallpaper");
    let ext = Path::new(orig_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png");

    let mut target = dest_root_canon.join(orig_name);
    let mut suffix = 2_u32;
    while target.exists() {
        target = dest_root_canon.join(format!("{stem}-{suffix}.{ext}"));
        suffix = suffix.saturating_add(1);
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dest_root_canon.join(format!(".niridesk-import-{}-{nonce}.tmp", std::process::id()));
    if let Err(err) = fs::copy(&src_canon, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err));
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(WallpaperError::Io(err));
    }
    Ok((target, true))
}

/// Scan the strictly fixed local wallpaper directory (`~/Pictures/Wallpapers`, deduplicated by
/// SHA-256 content hash) AND all Steam Workshop `431960` libraries.
pub fn scan_wallpaper_library(
    state: &WallpaperStateFile,
    _extra_roots: &[PathBuf],
) -> WallpaperLibrarySnapshot {
    let local_root = default_local_wallpapers_dir();
    let _ = fs::create_dir_all(&local_root);

    let mut roots: Vec<PathBuf> = vec![local_root];
    let mut push_unique = |p: PathBuf| {
        if !roots.contains(&p) {
            roots.push(p);
        }
    };

    for emb in state.embedded_workshop_roots() {
        push_unique(emb);
    }

    let steam_libs = discover_steam_libraries(None);
    let mut detected_assets: Option<PathBuf> = state
        .assets
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir());

    for lib in &steam_libs {
        let engine_dir = lib.join("steamapps/common/wallpaper_engine");
        if detected_assets.is_none() {
            let candidate_assets = engine_dir.join("assets");
            if candidate_assets.is_dir() {
                detected_assets = Some(candidate_assets);
            }
        }
        push_unique(
            lib.join("steamapps/workshop/content")
                .join(STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID),
        );
        push_unique(engine_dir.join("projects/myprojects"));
    }

    let mut items_by_key: HashMap<String, WallpaperItem> = HashMap::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut scanned_roots = Vec::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        scanned_roots.push(root.clone());
        scan_dir_recursive(
            &root,
            0,
            state,
            &mut visited_dirs,
            &mut items_by_key,
        );
        if items_by_key.len() >= MAX_LIBRARY_ITEMS || visited_dirs.len() >= MAX_SCAN_VISITED_DIRS {
            break;
        }
    }

    let truncated =
        items_by_key.len() >= MAX_LIBRARY_ITEMS || visited_dirs.len() >= MAX_SCAN_VISITED_DIRS;
    let mut raw_items: Vec<WallpaperItem> = items_by_key.into_values().collect();
    // Deduplicate local standalone files by SHA-256 content hash in deterministic path order;
    // skip disk reads & hashing for files whose exact `file_size_bytes` appears only once.
    raw_items.sort_by(|a, b| a.canonical_key.cmp(&b.canonical_key));
    let mut local_size_counts: HashMap<u64, usize> = HashMap::new();
    for item in &raw_items {
        if item.source == WallpaperSource::Local && item.project_dir.is_none() {
            *local_size_counts.entry(item.file_size_bytes).or_insert(0) += 1;
        }
    }
    let mut seen_local_hashes: HashSet<(u64, String)> = HashSet::new();
    let mut items = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        if item.source == WallpaperSource::Local
            && item.project_dir.is_none()
            && local_size_counts
                .get(&item.file_size_bytes)
                .copied()
                .unwrap_or(0)
                > 1
            && let Ok((len, fp, _)) = file_content_fingerprint_sha256(&item.media_path)
            && !seen_local_hashes.insert((len, fp))
        {
            continue;
        }
        items.push(item);
    }

    sort_wallpaper_items(&mut items);

    WallpaperLibrarySnapshot {
        items,
        assets_dir: detected_assets,
        backends: WallpaperBackendsInstalled::detect(),
        scanned_roots,
        truncated,
    }
}

fn sort_wallpaper_items(items: &mut [WallpaperItem]) {
    items.sort_by_cached_key(|item| {
        (
            !item.favorite,
            item.title.to_lowercase(),
            item.canonical_key.clone(),
        )
    });
}

/// Scan ONLY the explicitly supplied `explicit_roots` without auto-adding host Steam or `~/Pictures` folders.
pub fn scan_wallpaper_roots_isolated(
    state: &WallpaperStateFile,
    explicit_roots: &[PathBuf],
) -> WallpaperLibrarySnapshot {
    let mut items_by_key: HashMap<String, WallpaperItem> = HashMap::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut scanned_roots = Vec::new();

    for root in explicit_roots {
        if !root.is_dir() {
            continue;
        }
        scanned_roots.push(root.clone());
        scan_dir_recursive(
            root,
            0,
            state,
            &mut visited_dirs,
            &mut items_by_key,
        );
    }

    let mut items: Vec<WallpaperItem> = items_by_key.into_values().collect();
    sort_wallpaper_items(&mut items);

    WallpaperLibrarySnapshot {
        items,
        assets_dir: None,
        backends: WallpaperBackendsInstalled::detect(),
        scanned_roots,
        truncated: false,
    }
}

fn scan_dir_recursive(
    dir: &Path,
    depth: usize,
    state: &WallpaperStateFile,
    visited: &mut HashSet<PathBuf>,
    out: &mut HashMap<String, WallpaperItem>,
) {
    if depth > 3 || out.len() >= MAX_LIBRARY_ITEMS || visited.len() >= MAX_SCAN_VISITED_DIRS {
        return;
    }
    if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) && depth > 0 {
        return;
    }
    let resolved = if depth == 0 {
        fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    };
    if !visited.insert(resolved.clone()) {
        return;
    }

    let project_json = resolved.join("project.json");
    if project_json.is_file() {
        if let Some(item) = parse_workshop_project_dir(&resolved, &project_json, state) {
            out.insert(item.canonical_key.clone(), item);
        }
        return;
    }

    let Ok(entries) = fs::read_dir(&resolved) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().collect();
    children.sort_by_key(|e| e.file_name());

    for entry in children {
        if out.len() >= MAX_LIBRARY_ITEMS {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with('.'))
        {
            continue;
        }
        if ft.is_dir() {
            scan_dir_recursive(&path, depth + 1, state, visited, out);
        } else if ft.is_file()
            && let Some(item) = describe_standalone_media_file(&path, state)
        {
            out.insert(item.canonical_key.clone(), item);
        }
    }
}

/// Parse a Wallpaper Engine / Steam Workshop `431960/<id>/project.json` directory.
pub fn parse_workshop_project_dir(
    project_dir: &Path,
    project_json_path: &Path,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let (meta_stat, raw) = read_bounded_project_json(project_json_path)?;
    let clean_raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let json: Value = serde_json::from_str(clean_raw).ok()?;
    let obj = json.as_object()?;

    let raw_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("scene")
        .trim()
        .to_ascii_lowercase();

    // Never execute untrusted `application` projects (mirrors legacy security rule).
    let kind = match raw_type.as_str() {
        "video" => WallpaperKind::Video,
        "image" => WallpaperKind::Image,
        "web" => WallpaperKind::Web,
        "scene" | "" => WallpaperKind::Scene,
        "application" => return None,
        _ => WallpaperKind::Scene,
    };

    let folder_name = project_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wallpaper");

    let workshop_id = obj
        .get("workshopid")
        .and_then(|v| {
            v.as_str()
                .map(ToOwned::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .or_else(|| {
            if folder_name.chars().all(|c| c.is_ascii_digit()) {
                Some(folder_name.to_string())
            } else {
                None
            }
        });

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(folder_name)
        .to_string();

    let base_resolved = fs::canonicalize(project_dir).ok()?;
    let file_rel = obj.get("file").and_then(Value::as_str).unwrap_or("");
    let media_path = resolve_safe_child_file_canonical(&base_resolved, project_dir, file_rel)
        .unwrap_or_else(|| project_dir.to_path_buf());

    // If `type` was omitted/generic but `file` is clearly a video or image, refine `kind`.
    let refined_kind = if let Some(ext) = media_path.extension().and_then(|e| e.to_str()) {
        let ext_lower = ext.to_ascii_lowercase();
        if VIDEO_EXTENSIONS.contains(&ext_lower.as_str()) {
            WallpaperKind::Video
        } else if kind == WallpaperKind::Image
            || (IMAGE_EXTENSIONS.contains(&ext_lower.as_str()) && raw_type == "image")
        {
            WallpaperKind::Image
        } else {
            kind
        }
    } else {
        kind
    };

    let preview_rel = obj.get("preview").and_then(Value::as_str).unwrap_or("");
    let preview_path = resolve_safe_child_file_canonical(&base_resolved, project_dir, preview_rel)
        .or_else(|| {
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.gif"] {
                if let Some(safe) =
                    resolve_safe_child_file_canonical(&base_resolved, project_dir, fallback_name)
                {
                    return Some(safe);
                }
            }
            None
        });

    let mut tags = Vec::new();
    if let Some(arr) = obj.get("tags").and_then(Value::as_array) {
        for t in arr {
            if let Some(s) = t.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                tags.push(s.to_string());
            }
        }
    } else if let Some(s) = obj.get("tags").and_then(Value::as_str) {
        for part in s.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                tags.push(trimmed.to_string());
            }
        }
    }

    let content_rating = obj
        .get("contentrating")
        .and_then(Value::as_str)
        .unwrap_or("Everyone")
        .to_string();

    let dimensions = preview_path
        .as_deref()
        .and_then(sniff_file_dimensions_fast);
    let (resolution, aspect) = classify_resolution_and_aspect(&tags, dimensions);

    let dir_str = project_dir.to_string_lossy().into_owned();
    let source = if workshop_id.is_some() || dir_str.contains("/workshop/content/431960/") {
        WallpaperSource::SteamWorkshop
    } else if dir_str.contains("/defaultprojects/") {
        WallpaperSource::WallpaperEngineDefault
    } else {
        WallpaperSource::Local
    };

    let id = workshop_id
        .clone()
        .unwrap_or_else(|| sha256_hex(dir_str.as_bytes())[..16].to_string());
    let favorite = state.is_favorite(&dir_str)
        || workshop_id
            .as_deref()
            .is_some_and(|wid| state.is_favorite(wid));

    let media_meta = fs::metadata(&media_path).unwrap_or(meta_stat);
    let file_size_bytes = media_meta.len();
    let modified_unix_secs = media_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    Some(WallpaperItem {
        id,
        workshop_id,
        title,
        kind: refined_kind,
        source,
        canonical_key: dir_str,
        project_dir: Some(project_dir.to_path_buf()),
        media_path,
        preview_path,
        tags,
        resolution,
        dimensions,
        aspect,
        content_rating,
        favorite,
        file_size_bytes,
        modified_unix_secs,
    })
}

fn resolve_safe_child_file_canonical(
    base_resolved: &Path,
    base_dir: &Path,
    rel_raw: &str,
) -> Option<PathBuf> {
    let cleaned = rel_raw.trim().replace('\\', "/");
    if cleaned.is_empty() || cleaned.starts_with('/') {
        return None;
    }
    let joined = base_dir.join(&cleaned);
    let resolved = fs::canonicalize(&joined).ok()?;
    if resolved.starts_with(base_resolved) && resolved.is_file() {
        Some(resolved)
    } else {
        None
    }
}

#[allow(dead_code)]
fn resolve_safe_child_file(base_dir: &Path, rel_raw: &str) -> Option<PathBuf> {
    let base_resolved = fs::canonicalize(base_dir).ok()?;
    resolve_safe_child_file_canonical(&base_resolved, base_dir, rel_raw)
}

pub fn describe_standalone_media_file(
    path: &Path,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    let kind = if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        WallpaperKind::Image
    } else if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        WallpaperKind::Video
    } else {
        return None;
    };

    let meta = fs::metadata(path).ok()?;
    let path_str = path.to_string_lossy().into_owned();
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper")
        .replace(['_', '-'], " ");

    let dimensions = if kind == WallpaperKind::Image {
        sniff_file_dimensions_fast(path)
    } else {
        None
    };
    let (resolution, aspect) = classify_resolution_and_aspect(&[], dimensions);
    let preview_path = (kind == WallpaperKind::Image).then(|| path.to_path_buf());
    let id = sha256_hex(path_str.as_bytes())[..16].to_string();
    let favorite = state.is_favorite(&path_str);
    let modified_unix_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    Some(WallpaperItem {
        id,
        workshop_id: None,
        title,
        kind,
        source: WallpaperSource::Local,
        canonical_key: path_str,
        project_dir: None,
        media_path: path.to_path_buf(),
        preview_path,
        tags: Vec::new(),
        resolution,
        dimensions,
        aspect,
        content_rating: "Everyone".to_string(),
        favorite,
        file_size_bytes: meta.len(),
        modified_unix_secs,
    })
}

fn sniff_file_dimensions_fast(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    // EXIF-rich JPEGs often place SOF0/SOF2 past 4 KiB; read up to 64 KiB for JPEG headers.
    let cap = if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
    {
        65_536
    } else {
        4096
    };
    let mut header = vec![0_u8; cap];
    let n = f.read(&mut header).ok()?;
    if n < 24 {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "",
    };
    sniff_image_dimensions(mime, &header[..n])
}

fn classify_resolution_and_aspect(
    tags: &[String],
    dims: Option<(u32, u32)>,
) -> (WallpaperResolution, AspectCategory) {
    let joined = tags.join(" ").to_ascii_lowercase();

    let mut aspect = if joined.contains("ultrawide")
        || joined.contains("3440 x 1440")
        || joined.contains("2560 x 1080")
        || joined.contains("21:9")
        || joined.contains("32:9")
    {
        AspectCategory::Ultrawide21x9
    } else if joined.contains("portrait") || joined.contains("mobile") {
        AspectCategory::Portrait
    } else {
        AspectCategory::Standard16x9
    };

    let mut res = if joined.contains("3840 x 2160") || joined.contains("4k") || joined.contains("wuhd") {
        WallpaperResolution::Uhd4K
    } else if joined.contains("2560 x 1440") || joined.contains("2k") {
        WallpaperResolution::Qhd2K
    } else if joined.contains("1920 x 1080") || joined.contains("1080") {
        WallpaperResolution::Fhd1080p
    } else if aspect == AspectCategory::Ultrawide21x9 {
        WallpaperResolution::Ultrawide
    } else if aspect == AspectCategory::Portrait {
        WallpaperResolution::Portrait
    } else {
        WallpaperResolution::Unknown
    };

    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        let ratio = (w as f64) / (h as f64);
        if ratio < 0.9 {
            aspect = AspectCategory::Portrait;
        } else if ratio >= 2.1 {
            aspect = AspectCategory::Ultrawide21x9;
        } else if (1.5..2.1).contains(&ratio) {
            aspect = AspectCategory::Standard16x9;
        } else {
            aspect = AspectCategory::Other;
        }

        if res == WallpaperResolution::Unknown {
            res = if aspect == AspectCategory::Portrait {
                WallpaperResolution::Portrait
            } else if aspect == AspectCategory::Ultrawide21x9 {
                WallpaperResolution::Ultrawide
            } else if w >= 3840 || h >= 2160 {
                WallpaperResolution::Uhd4K
            } else if w >= 2560 || h >= 1440 {
                WallpaperResolution::Qhd2K
            } else if w >= 1920 || h >= 1080 {
                WallpaperResolution::Fhd1080p
            } else {
                WallpaperResolution::Unknown
            };
        }
    }

    (res, aspect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_vdf_workshop_431960_project_and_preserves_extra_wallpaper_json_fields() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-wp-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let workshop_item_dir = tmp.join("steamapps/workshop/content/431960/3031680243");
        fs::create_dir_all(&workshop_item_dir).unwrap();

        // Create a valid 3840x2160 PNG header as `preview.png` + `scene.pkg`
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&3840_u32.to_be_bytes());
        png.extend_from_slice(&2160_u32.to_be_bytes());
        fs::write(workshop_item_dir.join("preview.png"), &png).unwrap();
        fs::write(workshop_item_dir.join("scene.pkg"), b"PKGV001").unwrap();

        // UTF-8 BOM + Workshop `project.json`
        let project_json = "\u{feff}{\"title\":\"Miku Starlight 4K\",\"type\":\"Scene\",\"file\":\"scene.pkg\",\"preview\":\"preview.png\",\"tags\":[\"Anime\",\"3840 x 2160\"],\"contentrating\":\"Everyone\"}";
        fs::write(workshop_item_dir.join("project.json"), project_json).unwrap();

        // Verify `application` type is rejected safely
        let app_dir = tmp.join("steamapps/workshop/content/431960/9999999");
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("project.json"),
            r#"{"title":"Untrusted App","type":"application","file":"app.exe"}"#,
        )
        .unwrap();

        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "/home/user/.local/share/Steam"
    }
    "1"
    {
        "path"      "/mnt/games/SteamLibrary"
    }
}
"#;
        assert_eq!(
            parse_vdf_library_paths(vdf),
            vec![
                "/home/user/.local/share/Steam".to_string(),
                "/mnt/games/SteamLibrary".to_string()
            ]
        );

        // Verify lossless round-trip of extra fields (`scene_properties`, `playlists`)
        let raw_state = serde_json::json!({
            "roots": [],
            "assets": "/mnt/games/SteamLibrary/steamapps/common/wallpaper_engine/assets",
            "favorites": [workshop_item_dir.to_string_lossy()],
            "scene_properties": {
                "/mnt/games/SteamLibrary/steamapps/workshop/content/431960/3031680243": {
                    "bloom": 1.25
                }
            }
        });
        let state_file_path = tmp.join("wallpaper.json");
        fs::write(&state_file_path, serde_json::to_vec(&raw_state).unwrap()).unwrap();

        let loaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
        assert!(loaded.extra.contains_key("scene_properties"));

        let snap = scan_wallpaper_roots_isolated(
            &loaded,
            &[tmp.join("steamapps/workshop/content/431960")],
        );
        assert_eq!(snap.items.len(), 1, "Scene parsed and Application skipped");
        let item = &snap.items[0];
        assert_eq!(item.workshop_id.as_deref(), Some("3031680243"));
        assert_eq!(item.title, "Miku Starlight 4K");
        assert_eq!(item.kind, WallpaperKind::Scene);
        assert_eq!(item.resolution, WallpaperResolution::Uhd4K);
        assert_eq!(item.aspect, AspectCategory::Standard16x9);
        assert!(item.favorite);

        // Round-trip save must preserve `scene_properties`
        loaded.save_to(&state_file_path).unwrap();
        let reloaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
        assert_eq!(
            reloaded.extra.get("scene_properties"),
            loaded.extra.get("scene_properties")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn hardcoded_local_dir_and_sha256_import_dedup_work() {
        assert!(default_local_wallpapers_dir().ends_with("Pictures/Wallpapers"));

        let tmp = env::temp_dir().join(format!(
            "niridesk-wp-dedup-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dest = tmp.join("Wallpapers");
        let src_dir = tmp.join("Incoming");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&src_dir).unwrap();

        let src_a = src_dir.join("miku-a.png");
        let src_b_dup = src_dir.join("miku-copy.png");
        let src_c_unique = src_dir.join("miku-b.png");
        fs::write(&src_a, b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
        fs::write(&src_b_dup, b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
        fs::write(&src_c_unique, b"PNG_PAYLOAD_DIFFERENT_002").unwrap();

        let (first_path, copied1) = import_file_to_wallpapers_dir(&src_a, &dest).unwrap();
        assert!(copied1);
        assert!(first_path.is_file());

        let (dup_path, copied2) = import_file_to_wallpapers_dir(&src_b_dup, &dest).unwrap();
        assert!(!copied2);
        assert_eq!(dup_path, first_path);

        let (_, copied3) = import_file_to_wallpapers_dir(&src_c_unique, &dest).unwrap();
        assert!(copied3);

        fs::write(dest.join("z-manual-dup.png"), b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
        assert_eq!(deduplicate_local_wallpapers_dir(&dest).unwrap(), 1);
        assert!(first_path.is_file());
        assert!(!dest.join("z-manual-dup.png").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn loads_live_user_wallpaper_json_and_steam_workshop_431960_readonly() {
        let wp_path = WallpaperStateFile::default_path();
        if !wp_path.is_file() {
            return;
        }
        let state =
            WallpaperStateFile::load_from(&wp_path).expect("parse user 174KB wallpaper.json");
        let snap = scan_wallpaper_library(&state, &[]);
        assert!(
            !snap.scanned_roots.is_empty() || !snap.items.is_empty(),
            "expected live wallpaper scan to inspect configured roots"
        );
    }

    #[test]
    fn streaming_sha256_fingerprint_matches_in_memory_and_dry_run_duplicates_are_safe() {
        let tmp_hash_file = env::temp_dir().join(format!(
            "niridesk-stream-sha256-{}.bin",
            std::process::id()
        ));
        let payload = vec![0x5A_u8; 200 * 1024 + 137];
        fs::write(&tmp_hash_file, &payload).unwrap();
        let (len, digest, exact) = file_content_fingerprint_sha256(&tmp_hash_file).unwrap();
        assert!(exact);
        assert_eq!(len, payload.len() as u64);
        assert_eq!(digest, sha256_hex(&payload));
        let _ = fs::remove_file(&tmp_hash_file);

        let unique_dir = env::temp_dir().join(format!(
            "niridesk-wp-dryrun-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let wp_dir = unique_dir.join("local");
        fs::create_dir_all(&wp_dir).unwrap();
        let orig = wp_dir.join("01-niridesk.png");
        let dup = wp_dir.join("02-nd-copy.png");
        let dup_bytes = b"DUP_PAYLOAD_123456789";
        fs::write(&orig, dup_bytes).unwrap();
        fs::write(&dup, dup_bytes).unwrap();

        let corrupt_path = unique_dir.join("wallpaper.json");
        fs::write(&corrupt_path, b"{\"active_wallpaper\": ").unwrap();
        assert!(WallpaperStateFile::load_from(&corrupt_path).is_err());

        let preview = find_local_wallpaper_duplicates(&wp_dir).unwrap();
        assert_eq!(preview, vec![(dup.clone(), dup_bytes.len() as u64)]);
        assert!(dup.is_file(), "dry-run must not delete duplicates");

        assert_eq!(deduplicate_local_wallpapers_dir(&wp_dir).unwrap(), 1);
        assert!(!dup.exists());
        assert!(find_local_wallpaper_duplicates(&wp_dir).unwrap().is_empty());

        let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn fuzz_parse_vdf_library_paths_never_panics() {
        let mut seed: u64 = 0x5E1A_D1A9_0001_0001;
        let corpus = [
            "\"path\"\t\t\"/mnt/Games\"\n\"invalid\\",
            "\"path\" \"\"\"\" \"unclosed",
            "\"path\"   \"C:\\\\SteamLibrary\"\r\n\0\u{1F431}",
            "{{{{}}}}\"\"\"\n\t\"path\" \"/a/b/\u{3042}\"",
        ];
        for sample in corpus {
            let _ = parse_vdf_library_paths(sample);
        }
        let tokens = [
            "\"path\"",
            " ",
            "\t",
            "\n",
            "\"",
            "\\",
            "{",
            "}",
            "/",
            "libraryfolders",
            "\"mounted\"",
            "\u{65e5}",
            "\u{1F600}",
            "0",
            "\"/mnt/data\"",
        ];
        for _ in 0..600 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = ((seed >> 32) as usize % 24) + 1;
            let mut s = String::new();
            for _ in 0..len {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let idx = (seed >> 40) as usize % tokens.len();
                s.push_str(tokens[idx]);
            }
            let _ = parse_vdf_library_paths(&s);
        }
    }

    #[test]
    fn oversized_project_json_and_symlink_cycles_are_safely_rejected() {
        use std::os::unix::fs::symlink;

        let unique = env::temp_dir().join(format!(
            "niridesk-wp-symlinks-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);

        let big_dir = unique.join("big_proj");
        fs::create_dir_all(&big_dir).unwrap();
        let big_json = big_dir.join("project.json");
        let padding = " ".repeat(2_050_000);
        fs::write(
            &big_json,
            format!("{{\"title\":\"Huge\",{padding}\"type\":\"scene\"}}"),
        )
        .unwrap();
        let state = WallpaperStateFile::default();
        assert!(parse_workshop_project_dir(&big_dir, &big_json, &state).is_none());

        let outside_secret = unique.join("outside.json");
        fs::write(&outside_secret, r#"{"title":"Escape","type":"scene"}"#).unwrap();
        let sym_dir = unique.join("sym_proj");
        fs::create_dir_all(&sym_dir).unwrap();
        let sym_json = sym_dir.join("project.json");
        symlink(&outside_secret, &sym_json).unwrap();
        assert!(parse_workshop_project_dir(&sym_dir, &sym_json, &state).is_none());

        let root = unique.join("scan_root");
        let sub_a = root.join("sub_a");
        fs::create_dir_all(&sub_a).unwrap();
        fs::write(sub_a.join("safe.png"), b"PNG_DATA").unwrap();
        symlink(&root, sub_a.join("cycle_back")).unwrap();

        let mut visited = HashSet::new();
        let mut out = HashMap::new();
        scan_dir_recursive(&root, 0, &state, &mut visited, &mut out);
        assert_eq!(out.len(), 1);

        let _ = fs::remove_dir_all(&unique);
    }
}
