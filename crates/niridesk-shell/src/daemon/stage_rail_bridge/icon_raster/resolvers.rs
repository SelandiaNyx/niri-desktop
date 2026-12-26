//! UI slot, desktop app, and SNI tray icon resolvers for `stage_rail_bridge`.
//!
//! # Safety & Invariants
//! - Direct icon paths from `.desktop` entries or untrusted D-Bus SNI payloads must pass
//!   `is_safe_absolute_icon_file` (rejecting relative paths, `..`, NULs, and non-image exts).
//! - Dynamic `IconThemePath` additions are bounded by `STAGE_ADDED_ICON_PATHS` via
//!   `should_register_icon_theme_path` (`MAX_DYNAMIC_ICON_THEME_PATHS = 32`).

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};
use niridesk_sys::SniItemSnapshot;

/// Maximum square edge for SNI tray icons (`64 × 64 = 4_096 <= MAX_STAGE_ICON_PIXELS`).
const MAX_SNI_ICON_PX: u16 = 64;

const _: () = {
    assert!((MAX_SNI_ICON_PX as usize) * (MAX_SNI_ICON_PX as usize) <= MAX_STAGE_ICON_PIXELS);
};

use super::raster_io::{
    find_icon_file_in_dir, load_gio_icon_from_theme, load_icon_theme_as_rgba8,
    load_pixbuf_as_centered_rgba8, resize_rgba8_bilinear,
};
use super::ui_specs::{UiIconKind, build_ui_icon_specs};
use crate::daemon::stage_rail_bridge::state_projection::{
    match_desktop_app_for_stage, preferred_sni_icon_name, sni_pixmap_has_visible_pixels,
};
use crate::state::ShellModel;
use crate::surfaces::rail::bundled_icons::{
    load_ai_robot_svg_bytes, load_brand_svg_bytes, load_deck_sliders_svg_bytes,
    load_telem_svg_bytes, rasterize_svg_rgba8,
};
use crate::surfaces::rail::{is_safe_absolute_icon_file, should_register_icon_theme_path};

thread_local! {
    static STAGE_ADDED_ICON_PATHS: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
}

pub(in crate::daemon::stage_rail_bridge) fn resolve_ui_slot_icon_rgba8(
    model: &ShellModel,
    slot: &str,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let specs = build_ui_icon_specs(model);
    let spec = specs.iter().find(|s| s.slot == slot)?;

    match spec.kind {
        UiIconKind::BrandVector { vertical, dark } => {
            let bytes = load_brand_svg_bytes(vertical, dark);
            // `target_px` corresponds to logical 20px at output scale (`scale = dim / 20`):
            // horizontal lockup is 40×20 (`dim*2 × dim`); vertical lockup is 28×28 (`1.4*dim`).
            let (dst_w, dst_h) = if vertical {
                let side =
                    ((u32::from(dim) * 14).div_ceil(10) as u16).clamp(28, MAX_STAGE_TRAY_ICON_PX);
                (side, side)
            } else {
                let w = (dim.saturating_mul(2)).clamp(40, MAX_STAGE_TRAY_ICON_PX);
                let h = dim.clamp(20, MAX_STAGE_TRAY_ICON_PX);
                (w, h)
            };
            if let Some(img) = rasterize_svg_rgba8(bytes, dst_w, dst_h, None) {
                return Some(img);
            }
        }
        UiIconKind::BundledAiRobot => {
            let bytes = load_ai_robot_svg_bytes();
            if let Some(img) = rasterize_svg_rgba8(bytes, dim, dim, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::BundledDeckSliders => {
            let bytes = load_deck_sliders_svg_bytes();
            if let Some(img) = rasterize_svg_rgba8(bytes, dim, dim, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::BundledTelemetry(g) => {
            let bytes = load_telem_svg_bytes(g);
            let d = ((u32::from(dim) * 4 / 5) as u16 + 1) & !1;
            let d = d.clamp(16, MAX_STAGE_TRAY_ICON_PX);
            if let Some(img) = rasterize_svg_rgba8(bytes, d, d, spec.tint) {
                return Some(img);
            }
        }
        UiIconKind::ThemeSymbolic => {}
    }

    if let Some(img) = load_icon_theme_as_rgba8(spec.icon_name, dim, spec.tint) {
        return Some(img);
    }
    if let Some(stripped) = spec.icon_name.strip_suffix("-symbolic")
        && let Some(img) = load_icon_theme_as_rgba8(stripped, dim, None)
    {
        return Some(img);
    }
    None
}

pub(in crate::daemon::stage_rail_bridge) fn resolve_app_icon_rgba8(
    model: &ShellModel,
    app_key: &str,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    let entry = match_desktop_app_for_stage(app_key, &model.desktop_apps);
    if let Some(ic) = entry.and_then(|e| e.icon.as_deref()) {
        if ic.starts_with('/')
            && let Some(p) = is_safe_absolute_icon_file(ic)
            && let Some(img) = load_pixbuf_as_centered_rgba8(p, dim)
        {
            return Some(img);
        }
        let is_sym = ic.ends_with("-symbolic");
        if let Some(img) =
            load_icon_theme_as_rgba8(ic, dim, is_sym.then_some(model.theme.roles.ink))
        {
            return Some(img);
        }
    }
    // Try direct `app_id` or lowercase `app_id` or last reverse-DNS segment in IconTheme.
    let low = app_key.to_ascii_lowercase();
    let last_seg = low.rsplit('.').next().unwrap_or(&low);
    for cand in [app_key, low.as_str(), last_seg] {
        if !cand.is_empty()
            && let Some(img) = load_icon_theme_as_rgba8(cand, dim, None)
        {
            return Some(img);
        }
    }
    load_icon_theme_as_rgba8(
        "application-x-executable-symbolic",
        dim,
        Some(model.theme.roles.ink),
    )
}

/// Resolve an SNI tray item's icon into HiDPI straight-RGBA8 pixels (`target_px × target_px`,
/// clamped to `16..=64`), honoring Arch `breeze-dark` / Fcitx5 icon rules, custom `icon_theme_path`,
/// GTK4 `IconTheme` SVGs/PNGs, and SNI `icon_pixmap` fallback.
pub(crate) fn resolve_sni_tray_icon_rgba8(
    item: &SniItemSnapshot,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let dim = target_px.clamp(16, MAX_SNI_ICON_PX);
    let preferred_name = preferred_sni_icon_name(item);
    let is_fcitx = item.id.to_ascii_lowercase().contains("fcitx")
        || item.title.contains("输入法")
        || preferred_name.to_ascii_lowercase().contains("fcitx");

    if !preferred_name.is_empty() {
        if let Some(safe_path) = is_safe_absolute_icon_file(preferred_name)
            && let Some(img) = load_pixbuf_as_centered_rgba8(safe_path, dim)
        {
            return Some(img);
        }
        if let Some(ref theme_path) = item.icon_theme_path {
            let tp = Path::new(theme_path);
            if let Some(found) = find_icon_file_in_dir(tp, preferred_name)
                && let Some(img) = load_pixbuf_as_centered_rgba8(&found, dim)
            {
                return Some(img);
            }
        }

        let mut candidates: Vec<String> = Vec::with_capacity(8);
        if is_fcitx
            && matches!(
                preferred_name,
                "input-keyboard-symbolic" | "input-keyboard" | "fcitx-kbd-symbolic"
            )
        {
            candidates.push("fcitx-kbd".to_string());
        }
        candidates.push(preferred_name.to_string());
        if let Some(stripped) = preferred_name.strip_suffix("-symbolic") {
            candidates.push(stripped.to_string());
        }
        if let Some(stripped_app) = preferred_name.strip_prefix("org.fcitx.Fcitx5.") {
            candidates.push(stripped_app.to_string());
            if let Some(s) = stripped_app.strip_suffix("-symbolic") {
                candidates.push(s.to_string());
            }
        }
        if is_fcitx {
            for fb in ["fcitx", "org.fcitx.Fcitx5", "input-keyboard-symbolic"] {
                candidates.push(fb.to_string());
            }
        }

        // Gate on `is_initialized_main_thread()` so concurrent test threads or background callers
        // never touch GTK `Display`/`IconTheme` off the GTK main thread (which panics).
        if gtk4::is_initialized_main_thread()
            && let Some(display) = gdk4::Display::default()
        {
            let icon_theme = gtk4::IconTheme::for_display(&display);
            if let Some(ref theme_path) = item.icon_theme_path {
                let tp = Path::new(theme_path);
                let should_add = STAGE_ADDED_ICON_PATHS
                    .with(|paths| should_register_icon_theme_path(&mut paths.borrow_mut(), tp));
                if should_add && !icon_theme.search_path().iter().any(|p| p == tp) {
                    icon_theme.add_search_path(tp);
                }
            }
            for cand in &candidates {
                if let Some(img) = load_gio_icon_from_theme(&icon_theme, cand, dim) {
                    return Some(img);
                }
            }
        }
    }

    if let Some(ref pix) = item.icon_pixmap
        && pix.width > 0
        && pix.height > 0
        && sni_pixmap_has_visible_pixels(&pix.rgba8)
        && let Some(resized) = resize_rgba8_bilinear(&pix.rgba8, pix.width, pix.height, dim, dim)
    {
        return Some((dim, dim, resized));
    }

    None
}
