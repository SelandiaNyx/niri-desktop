//! Local `~/Pictures/Wallpapers` & Steam Workshop `431960` library scanner, SHA-256 content
//! deduplication/import, thumbnail/image dimension sniffer, and Valve `libraryfolders.vdf` parser.
//!
//! - **Submodule layout**:
//!   - `models.rs` — Scan limit constants, metadata enums, `WallpaperItem`, backend detection.
//!   - `dedup_and_import.rs` — Steam VDF discovery, streaming SHA-256 fingerprinting, dedup & import.
//!   - `library_scan.rs` — Bounded recursive library scan, Workshop `project.json` & dimension sniffing.
//!   - `tests.rs` — Unit & fuzz tests for VDF, Workshop, SHA-256 dedup & symlink-cycle rejection.
//! - **Explicitly does NOT own**: `wallpaper.json` persistence (`state.rs`), interactive
//!   `general.properties` parsing (`scene_props.rs`), occlusion/mute policies (`policies.rs`), or
//!   daemon/process control (`controller.rs`).
//! - **Fault-isolation & safety boundaries**: Rejects symlinked directories/manifests and
//!   `project.json` files >2 MiB; caps library scans (`MAX_LIBRARY_ITEMS`, `MAX_SCAN_VISITED_DIRS`);
//!   streaming 64 KiB buffer avoids reading huge videos completely into memory.

mod dedup_and_import;
mod library_scan;
mod models;

pub use dedup_and_import::{
    deduplicate_local_wallpapers_dir, default_local_wallpapers_dir, discover_steam_libraries,
    find_local_wallpaper_duplicates, import_file_to_local_wallpapers_dir, parse_vdf_library_paths,
};
#[cfg(test)]
use dedup_and_import::{file_content_fingerprint_sha256, import_file_to_wallpapers_dir};
pub use library_scan::{
    describe_standalone_media_file, parse_workshop_project_dir, scan_wallpaper_library,
    scan_wallpaper_roots_isolated,
};
pub use models::{
    AspectCategory, WallpaperBackendsInstalled, WallpaperItem, WallpaperKind,
    WallpaperLibrarySnapshot, WallpaperResolution, WallpaperSource, WallpaperToolchain,
};

#[cfg(test)]
mod tests;
