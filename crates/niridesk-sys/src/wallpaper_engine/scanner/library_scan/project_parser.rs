//! Steam Workshop `431960` `project.json` parser, canonical child-path confinement, and
//! standalone local media descriptor for `wallpaper_engine::scanner::library_scan`.
//!
//! - **What this file owns**: `parse_workshop_project_dir`, `describe_standalone_media_file`,
//!   and canonical child-path resolution helpers (`resolve_safe_child_file*`).
//! - **Explicitly does NOT touch**: Directory traversal (`scan_roots.rs`), Steam VDF discovery
//!   (`dedup_and_import.rs`), or dimension/aspect/Bidi internals (`metadata.rs`).
//! - **Security boundaries**:
//!   - Rejects untrusted `type: "application"` projects so executables are never launched.
//!   - Relies on `read_bounded_project_json` (symlink rejection + 2 MiB cap) and strips UTF-8 BOM.
//!   - Sanitizes untrusted display strings (`title`, `tags`, `content_rating`) against Unicode
//!     Bidi overrides, invisible format chars, and control characters with length/count caps.
//!   - Confines `file` and `preview` references to canonical paths inside `project_dir`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use super::metadata::{
    MAX_CONTENT_RATING_CHARS, MAX_TAG_CHARS, MAX_TAGS, MAX_TITLE_CHARS,
    classify_resolution_and_aspect, sanitize_wallpaper_text, sniff_file_dimensions_fast,
};
use crate::db::sha256_hex;
use crate::wallpaper_engine::scanner::models::{
    WallpaperItem, WallpaperKind, WallpaperSource,
};
use crate::wallpaper_engine::state::WallpaperStateFile;
use crate::wallpaper_engine::{IMAGE_EXTENSIONS, VIDEO_EXTENSIONS, read_bounded_project_json};

const MAX_WORKSHOP_ID_CHARS: usize = 32;
const MAX_RAW_TAGS_INSPECTED: usize = 256;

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
        .filter(|s| {
            !s.is_empty()
                && s.len() <= MAX_WORKSHOP_ID_CHARS
                && s.chars().all(|c| c.is_ascii_digit())
        })
        .or_else(|| {
            if !folder_name.is_empty()
                && folder_name.len() <= MAX_WORKSHOP_ID_CHARS
                && folder_name.chars().all(|c| c.is_ascii_digit())
            {
                Some(folder_name.to_string())
            } else {
                None
            }
        });

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_wallpaper_text(s, MAX_TITLE_CHARS))
        .or_else(|| sanitize_wallpaper_text(folder_name, MAX_TITLE_CHARS))
        .unwrap_or_else(|| "wallpaper".to_string());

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

    let tags = parse_bounded_tags(obj.get("tags"));

    let content_rating = obj
        .get("contentrating")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_wallpaper_text(s, MAX_CONTENT_RATING_CHARS))
        .unwrap_or_else(|| "Everyone".to_string());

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

fn parse_bounded_tags(raw_tags: Option<&Value>) -> Vec<String> {
    let mut tags = Vec::new();
    let push_sanitized = |out: &mut Vec<String>, s: &str| {
        if out.len() >= MAX_TAGS {
            return;
        }
        if let Some(clean) = sanitize_wallpaper_text(s, MAX_TAG_CHARS) {
            out.push(clean);
        }
    };

    if let Some(arr) = raw_tags.and_then(Value::as_array) {
        for t in arr.iter().take(MAX_RAW_TAGS_INSPECTED) {
            if tags.len() >= MAX_TAGS {
                break;
            }
            if let Some(s) = t.as_str() {
                push_sanitized(&mut tags, s);
            }
        }
    } else if let Some(s) = raw_tags.and_then(Value::as_str) {
        for part in s.split(',').take(MAX_RAW_TAGS_INSPECTED) {
            if tags.len() >= MAX_TAGS {
                break;
            }
            push_sanitized(&mut tags, part);
        }
    }
    tags
}

fn resolve_safe_child_file_canonical(
    base_resolved: &Path,
    base_dir: &Path,
    rel_raw: &str,
) -> Option<PathBuf> {
    if rel_raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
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

/// Build a [`WallpaperItem`] descriptor for a standalone local image or video file.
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

    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let path_str = path.to_string_lossy().into_owned();
    let raw_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper")
        .replace(['_', '-'], " ");
    let title = sanitize_wallpaper_text(&raw_title, MAX_TITLE_CHARS)
        .unwrap_or_else(|| "Wallpaper".to_string());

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
