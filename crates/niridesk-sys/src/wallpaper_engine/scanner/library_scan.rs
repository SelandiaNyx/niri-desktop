//! Bounded recursive wallpaper library scanner, Steam Workshop `project.json` parser,
//! standalone media descriptor, fast image dimension sniffer, and resolution/aspect classifier.
//!
//! - **What this file owns**: `scan_wallpaper_library`, `scan_wallpaper_roots_isolated`,
//!   `scan_dir_recursive`, `parse_workshop_project_dir`, `describe_standalone_media_file`.
//! - **Explicitly does NOT touch**: Steam VDF parsing or SHA-256 import/dedup (`dedup_and_import.rs`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use super::dedup_and_import::{
    default_local_wallpapers_dir, discover_steam_libraries, file_content_fingerprint_sha256,
};
use super::models::{
    AspectCategory, MAX_LIBRARY_ITEMS, MAX_SCAN_VISITED_DIRS, WallpaperBackendsInstalled,
    WallpaperItem, WallpaperKind, WallpaperLibrarySnapshot, WallpaperResolution, WallpaperSource,
};
use crate::db::{sha256_hex, sniff_image_dimensions};
use crate::wallpaper_engine::state::WallpaperStateFile;
use crate::wallpaper_engine::{
    IMAGE_EXTENSIONS, STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID, VIDEO_EXTENSIONS,
    read_bounded_project_json,
};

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

pub(super) fn scan_dir_recursive(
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

    let mut res =
        if joined.contains("3840 x 2160") || joined.contains("4k") || joined.contains("wuhd") {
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
