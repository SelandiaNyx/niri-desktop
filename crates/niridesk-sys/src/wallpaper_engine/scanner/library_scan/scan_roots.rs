//! Root discovery, SHA-256 local deduplication, sorting, and bounded recursive traversal
//! for `wallpaper_engine::scanner::library_scan`.
//!
//! - **What this file owns**: `scan_wallpaper_library`, `scan_wallpaper_roots_isolated`,
//!   `scan_dir_recursive`, and deterministic `sort_wallpaper_items`.
//! - **Explicitly does NOT touch**: Steam VDF parsing (`dedup_and_import.rs`), `project.json`
//!   field decoding (`project_parser.rs`), or Bidi/dimension helpers (`metadata.rs`).
//! - **Safety & fault-isolation boundaries**:
//!   - Caps recursion at depth `<= 3`, items at `MAX_LIBRARY_ITEMS`, and visited directories at
//!     `MAX_SCAN_VISITED_DIRS`.
//!   - Rejects symlinked subdirectories (for `depth > 0`) and symlinked files, plus dotfiles.
//!   - Hashes local standalone files only when two or more share the exact same byte length.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::project_parser::{describe_standalone_media_file, parse_workshop_project_dir};
use crate::wallpaper_engine::STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID;
use crate::wallpaper_engine::scanner::dedup_and_import::{
    default_local_wallpapers_dir, discover_steam_libraries, file_content_fingerprint_sha256,
};
use crate::wallpaper_engine::scanner::models::{
    MAX_LIBRARY_ITEMS, MAX_SCAN_VISITED_DIRS, WallpaperBackendsInstalled, WallpaperItem,
    WallpaperLibrarySnapshot, WallpaperSource,
};
use crate::wallpaper_engine::state::WallpaperStateFile;

/// Maximum recursive directory depth beneath a configured scan root.
pub(super) const MAX_SCAN_DEPTH: usize = 3;
/// Hard ceiling on raw entries collected from any single directory before sorting.
const MAX_DIR_ENTRIES_PER_DIR: usize = 16_384;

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
        scan_dir_recursive(&root, 0, state, &mut visited_dirs, &mut items_by_key);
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
        scan_dir_recursive(root, 0, state, &mut visited_dirs, &mut items_by_key);
        if items_by_key.len() >= MAX_LIBRARY_ITEMS || visited_dirs.len() >= MAX_SCAN_VISITED_DIRS {
            break;
        }
    }

    let truncated =
        items_by_key.len() >= MAX_LIBRARY_ITEMS || visited_dirs.len() >= MAX_SCAN_VISITED_DIRS;
    let mut items: Vec<WallpaperItem> = items_by_key.into_values().collect();
    sort_wallpaper_items(&mut items);

    WallpaperLibrarySnapshot {
        items,
        assets_dir: None,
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

/// Bounded recursive directory traversal that stops at `MAX_SCAN_DEPTH`, rejects symlinks
/// beneath roots, skips dotfiles, and halts descending when a Workshop `project.json` is found.
pub(in crate::wallpaper_engine::scanner) fn scan_dir_recursive(
    dir: &Path,
    depth: usize,
    state: &WallpaperStateFile,
    visited: &mut HashSet<PathBuf>,
    out: &mut HashMap<String, WallpaperItem>,
) {
    if depth > MAX_SCAN_DEPTH
        || out.len() >= MAX_LIBRARY_ITEMS
        || visited.len() >= MAX_SCAN_VISITED_DIRS
    {
        return;
    }
    if fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) && depth > 0 {
        return;
    }
    // Canonicalize only the root directory (`depth == 0`) to avoid redundant `lstat`/`readlink`
    // syscalls on every nested entry while still normalizing symlinked root locations.
    let resolved = if depth == 0 {
        fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    };
    if !visited.insert(resolved.clone()) {
        return;
    }

    let project_json = resolved.join("project.json");
    if fs::symlink_metadata(&project_json).is_ok_and(|m| m.is_file()) {
        if let Some(item) = parse_workshop_project_dir(&resolved, &project_json, state) {
            out.insert(item.canonical_key.clone(), item);
        }
        return;
    }

    let Ok(entries) = fs::read_dir(&resolved) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().take(MAX_DIR_ENTRIES_PER_DIR).collect();
    children.sort_by_key(|e| e.file_name());

    for entry in children {
        if out.len() >= MAX_LIBRARY_ITEMS || visited.len() >= MAX_SCAN_VISITED_DIRS {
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
