//! Resolve the requested active image or its static preview off GTK.
//! The backend checks the pinned image and decoder separately. Nothing
//! from a Workshop manifest can be used as a command or public path.

use niridesk_sys::{WallpaperItem, WallpaperStateFile};
use std::path::{Path, PathBuf};

fn is_supported_greeter_image_file(path: &Path) -> bool {
    if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

pub(in crate::domains::appearance) fn resolve_active_greeter_wallpaper_image(
    state: &WallpaperStateFile,
    library_items: &[WallpaperItem],
) -> Option<PathBuf> {
    let sel = state.selection.as_ref()?;
    // Legacy selections contain padding around paths. Preserve interior
    // whitespace and validate the resolved absolute path before reading.
    let raw_path = sel.path.trim();
    if !raw_path.is_empty() {
        let direct = Path::new(raw_path);
        if is_supported_greeter_image_file(direct) {
            return Some(direct.to_path_buf());
        }
    }

    if let Some(item) = library_items.iter().find(|item| {
        (!raw_path.is_empty() && item.canonical_key == raw_path)
            || (!raw_path.is_empty() && item.media_path == Path::new(raw_path))
    }) && let Some(preview) = item.effective_preview_image()
        && is_supported_greeter_image_file(preview)
    {
        return Some(preview.to_path_buf());
    }

    if let Some(ref fb) = sel.fallback {
        let fb_path = Path::new(fb.trim());
        if is_supported_greeter_image_file(fb_path) {
            return Some(fb_path.to_path_buf());
        }
    }

    if !raw_path.is_empty() {
        let dir = Path::new(raw_path);
        if dir.is_absolute() && dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            let project_json = dir.join("project.json");
            if let Ok(raw_json) =
                niridesk_sys::fs_safe::read_string_bounded_strict(&project_json, 512 * 1024, true)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(
                    raw_json.strip_prefix('\u{feff}').unwrap_or(&raw_json),
                )
                && let Some(prev_rel) = val.get("preview").and_then(|v| v.as_str())
            {
                let rel = Path::new(prev_rel);
                if !rel.is_absolute()
                    && !rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    let cand = dir.join(rel);
                    if is_supported_greeter_image_file(&cand) {
                        return Some(cand);
                    }
                }
            }
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.jpeg"] {
                let cand = dir.join(fallback_name);
                if is_supported_greeter_image_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    None
}
