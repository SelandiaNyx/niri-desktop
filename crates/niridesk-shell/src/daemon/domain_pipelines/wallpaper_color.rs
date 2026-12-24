//! Wallpaper color-field extraction, temporal OKLCH damper stepping, and adaptive glass scrim CSS.
//!
//! - **What this file owns**: `bump_wallpaper_seq`, `is_stale_wallpaper_color_result`, scrim boost
//!   math & GTK 4.12 CSS emitter, `step_wallpaper_color_damper`, `decode_scaled_rgba_pixbuf`,
//!   `ShellCoordinator::schedule_static_wallpaper_color_extraction`, and `sync_adaptive_scrim_provider`.
//! - **Explicitly does NOT own**: Wallpaper UI event switching (`wallpaper_events.rs`).
//! - **Safety invariants**: Non-finite luminance/dt inputs clamp safely to `0.0`; `wallpaper_color_gen`
//!   and exact path matching drop stale background extraction results.

use std::path::Path;

use niridesk_design::{
    ColorFieldDamper, ColorFieldFrame, DampedColorOutput, MAX_OPACITY_OVERRIDE,
    MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb,
};

use super::super::ShellCoordinator;
use crate::state::UiEvent;

pub(super) fn bump_wallpaper_seq(guard: &mut ShellCoordinator) -> u64 {
    let next_seq = guard
        .surface_unmap_seq
        .get("niridesk-wallpaper")
        .copied()
        .unwrap_or(0)
        .wrapping_add(1);
    guard.surface_unmap_seq.insert("niridesk-wallpaper", next_seq);
    next_seq
}

/// Pure race-guard predicate: returns `true` when an async wallpaper color-extraction result
/// belongs to an outdated wallpaper switch (generation mismatch OR path mismatch).
pub(crate) fn is_stale_wallpaper_color_result(
    active_gen: u64,
    expected_path: Option<&str>,
    current_wallpaper_path: Option<&str>,
    incoming_gen: Option<u64>,
    incoming_path: &str,
) -> bool {
    if let Some(generation_id) = incoming_gen
        && generation_id != active_gen
    {
        return true;
    }
    if let Some(exp) = expected_path
        && exp != incoming_path
    {
        return true;
    }
    if expected_path.is_none()
        && let Some(cur) = current_wallpaper_path
        && !cur.is_empty()
        && cur != incoming_path
    {
        return true;
    }
    false
}

/// Maximum elapsed step time (`seconds`) passed into `ColorFieldDamper::step` so suspend/resume
/// gaps do not feed extreme deltas into the temporal smoother.
pub(crate) const MAX_DAMPER_DT_SECS: f64 = 5.0;

/// Maximum adaptive glass opacity reinforcement applied over extreme wallpaper edges.
pub(crate) const MAX_ADAPTIVE_SCRIM_BOOST: f32 = 0.14;

/// Dark-mode edge luminance threshold (`p95`) above which glass scrim gently thickens.
pub(crate) const DARK_MODE_BRIGHT_EDGE_THRESHOLD: f32 = 0.65;

/// Light-mode edge luminance threshold (`p95`) below which frosted backing gently reinforces.
pub(crate) const LIGHT_MODE_DARK_EDGE_THRESHOLD: f32 = 0.35;

/// Convert a normalized luminance `0.0..=1.0` to integer permille `0..=1000`.
#[inline]
pub(crate) fn unit_f32_to_permille(v: f32) -> u16 {
    if !v.is_finite() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * 1000.0).round() as u16
}

/// Convert integer permille `0..=1000` back into normalized luminance `0.0..=1.0`.
#[inline]
pub(crate) fn permille_to_unit_f32(v: u16) -> f32 {
    (f32::from(v) / 1000.0).clamp(0.0, 1.0)
}

/// Compute bounded ephemeral glass opacity boost `[0.0, +0.14]` from 4-edge `p95` wallpaper luminance
/// (`[top, bottom, left, right]`) to preserve text legibility over extreme bright/dark backdrops.
///
/// - **Dark mode**: ramps smoothly when the brightest edge strip exceeds `0.65`.
/// - **Light mode**: ramps smoothly when the darkest edge strip drops below `0.35`.
/// - Non-finite inputs are ignored safely (`0.0`).
pub(crate) fn adaptive_scrim_opacity_boost(edge_luma_p95: [f32; 4], is_dark: bool) -> f32 {
    if is_dark {
        let max_edge = edge_luma_p95
            .into_iter()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .fold(0.0_f32, f32::max);
        if max_edge <= DARK_MODE_BRIGHT_EDGE_THRESHOLD {
            0.0
        } else {
            let span = 1.0 - DARK_MODE_BRIGHT_EDGE_THRESHOLD;
            ((max_edge - DARK_MODE_BRIGHT_EDGE_THRESHOLD) / span * MAX_ADAPTIVE_SCRIM_BOOST)
                .clamp(0.0, MAX_ADAPTIVE_SCRIM_BOOST)
        }
    } else {
        let min_edge = edge_luma_p95
            .into_iter()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .fold(1.0_f32, f32::min);
        if min_edge >= LIGHT_MODE_DARK_EDGE_THRESHOLD {
            0.0
        } else {
            ((LIGHT_MODE_DARK_EDGE_THRESHOLD - min_edge) / LIGHT_MODE_DARK_EDGE_THRESHOLD
                * MAX_ADAPTIVE_SCRIM_BOOST)
                .clamp(0.0, MAX_ADAPTIVE_SCRIM_BOOST)
        }
    }
}

/// Emit valid GTK 4.12 static CSS overriding only glass layer-shell `background-color` opacity
/// when `boost > 0.001`; returns an empty string otherwise so static presets stay untouched.
pub(crate) fn generate_adaptive_scrim_css(theme: &ResolvedTheme, boost: f32) -> String {
    if !boost.is_finite() || boost <= 0.001 {
        return String::new();
    }
    let b = boost.clamp(0.0, MAX_ADAPTIVE_SCRIM_BOOST);
    let r = &theme.roles;
    let e = &theme.elevation;
    let rail_op = (e.rail_opacity + b).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    let deck_op = (e.deck_opacity + b).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    let osd_op = (e.osd_opacity + b).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    let rail_bg = r.surface_low.to_rgba_css(rail_op);
    let island_bg = r.surface_card.to_rgba_css(rail_op);
    let deck_bg = r.surface_card.to_rgba_css(deck_op);
    let osd_bg = r.surface_highest.to_rgba_css(osd_op);
    format!(
        ".nd-rail {{ background-color: {rail_bg}; }}\n\
         .nd-rail-island {{ background-color: {island_bg}; }}\n\
         .nd-quick-deck, .nd-notification-drawer, .nd-omniray, .nd-ai-drawer, .nd-dynamic-island {{ background-color: {deck_bg}; }}\n\
         .nd-osd-pill, .nd-toast {{ background-color: {osd_bg}; }}\n"
    )
}

/// Return `true` only when `incoming` seed list differs from `existing` (case-insensitive hex).
pub(crate) fn should_persist_dynamic_seeds(existing: &[String], incoming: &[String]) -> bool {
    if existing.len() != incoming.len() {
        return true;
    }
    existing
        .iter()
        .zip(incoming.iter())
        .any(|(a, b)| !a.trim().eq_ignore_ascii_case(b.trim()))
}

/// Return `true` when the damped seed both passed the damper's deadzone/scene-cut gate AND differs
/// from the currently active `wallpaper_seed`.
pub(crate) fn should_apply_damped_seed(
    active_seed: Option<&str>,
    damped_seed_hex: &str,
    damper_changed: bool,
) -> bool {
    damper_changed
        && active_seed.is_none_or(|cur| !cur.trim().eq_ignore_ascii_case(damped_seed_hex.trim()))
}

/// Synthesize a compact 16-bin luminance histogram peaking at `mean_luma` so upstream
/// `mean_luma_permille` updates still participate in `ColorFieldDamper`'s Bhattacharyya detector.
fn synthesize_luma_hist(mean_luma: Option<f32>) -> [f32; 16] {
    let Some(luma) = mean_luma.filter(|v| v.is_finite()) else {
        return [1.0 / 16.0; 16];
    };
    let mut hist = [0.0_f32; 16];
    let idx = (luma.clamp(0.0, 1.0) * 15.0).round() as usize;
    hist[idx.min(15)] = 1.0;
    hist
}

/// Parse hex seed strings and step `ColorFieldDamper` with clamped `dt_secs` (`0.0..=5.0`).
///
/// When `upstream_scene_cut` is explicitly set (e.g., by `niridesk-wallpaperd` on video cut or
/// initial load), resets the damper and passes `dt_secs = 0.0` so the new scene snaps immediately
/// while seeding the damper cleanly for subsequent continuous frames.
pub(crate) fn step_wallpaper_color_damper(
    damper: &mut ColorFieldDamper,
    seeds_hex: &[String],
    edge_luma_p95: Option<[f32; 4]>,
    mean_luma: Option<f32>,
    upstream_scene_cut: bool,
    dt_secs: f64,
) -> Option<DampedColorOutput> {
    let seeds: Vec<Rgb> = seeds_hex
        .iter()
        .filter_map(|s| Rgb::from_hex(s).ok())
        .collect();
    if seeds.is_empty() {
        return None;
    }
    let frame = ColorFieldFrame {
        seeds,
        edge_luma_p95: edge_luma_p95.unwrap_or([0.12; 4]),
        mean_luma: mean_luma.unwrap_or(0.12).clamp(0.0, 1.0),
        luma_hist: synthesize_luma_hist(mean_luma),
    };
    if upstream_scene_cut {
        damper.reset();
        Some(damper.step(&frame, 0.0))
    } else {
        let clamped_dt = if dt_secs.is_finite() {
            dt_secs.clamp(0.0, MAX_DAMPER_DT_SECS)
        } else {
            0.0
        };
        Some(damper.step(&frame, clamped_dt))
    }
}

/// Lightweight scaled RGBA8 decoder invoked ONLY on SHA-256 cache miss inside the shared
/// `niridesk_design::extract_or_load_cached_color_field` helper.
fn decode_scaled_rgba_pixbuf(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 128, 72, true).ok()?;
    let w = pb.width().max(1) as usize;
    let h = pb.height().max(1) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` stays alive.
    let raw = unsafe { pb.pixels() };
    if raw.len() < rowstride.saturating_mul(h.saturating_sub(1)).saturating_add(w * channels) {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &raw[y * rowstride..];
        for x in 0..w {
            let off = x * channels;
            let r = row[off];
            let g = row[off + 1];
            let b = row[off + 2];
            let a = if channels >= 4 { row[off + 3] } else { 255 };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some((rgba, w as u32, h as u32))
}

fn is_static_raster_wallpaper_path(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .is_some_and(|e| {
                matches!(
                    e.as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" | "gif"
                )
            })
}

impl ShellCoordinator {
    /// Schedule non-blocking static wallpaper color extraction on GLib's thread pool using the
    /// shared `niridesk_design::extract_or_load_cached_color_field` SHA-256 disk cache, protected
    /// by monotonic `wallpaper_color_gen` + exact path race guards.
    pub(crate) fn schedule_static_wallpaper_color_extraction(&mut self, path: &str) {
        self.wallpaper_color_gen = self.wallpaper_color_gen.wrapping_add(1);
        self.expected_wallpaper_color_path = Some(path.to_string());
        if self.model.ephemeral {
            return;
        }
        let p = Path::new(path);
        if !is_static_raster_wallpaper_path(p) {
            return;
        }
        let generation_id = self.wallpaper_color_gen;
        let path_owned = path.to_string();
        let ui_tx = self.ui_tx.clone();
        gio::spawn_blocking(move || {
            let cache_dir = niridesk_design::default_color_cache_dir();
            if let Some(frame) = niridesk_design::extract_or_load_cached_color_field(
                cache_dir.as_deref(),
                Path::new(&path_owned),
                decode_scaled_rgba_pixbuf,
            ) {
                let seeds_hex: Vec<String> = frame.seeds.iter().map(|c| c.to_hex()).collect();
                if !seeds_hex.is_empty() {
                    let edge_luma_p95_permille = frame.edge_luma_p95.map(unit_f32_to_permille);
                    let mean_luma_permille = unit_f32_to_permille(frame.mean_luma);
                    let _ = ui_tx.send(UiEvent::WallpaperColorFieldReady {
                        generation: Some(generation_id),
                        path: path_owned,
                        seeds_hex,
                        edge_luma_p95_permille: Some(edge_luma_p95_permille),
                        mean_luma_permille: Some(mean_luma_permille),
                        scene_cut: true,
                    });
                }
            }
        });
    }
}

pub(super) fn sync_adaptive_scrim_provider(guard: &mut ShellCoordinator) {
    let boost = guard.last_edge_luma_p95.map_or(0.0, |edges| {
        adaptive_scrim_opacity_boost(edges, guard.model.theme.mode.is_dark())
    });
    let card_bits = u32::from_be_bytes([
        0,
        guard.model.theme.roles.surface_card.r,
        guard.model.theme.roles.surface_card.g,
        guard.model.theme.roles.surface_card.b,
    ]);
    let next_key = (
        (boost * 1000.0).round() as u32,
        guard.model.theme.mode.is_dark(),
        card_bits,
    );
    if guard.last_applied_scrim_key == Some(next_key) {
        return;
    }
    let css = generate_adaptive_scrim_css(&guard.model.theme, boost);
    guard.adaptive_scrim_provider.load_from_string(&css);
    guard.last_applied_scrim_key = Some(next_key);
    guard.drain_css_errors();
}
