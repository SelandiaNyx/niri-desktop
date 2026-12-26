//! Event-driven EGL rendering routines for secondary per-output background and rail surfaces.
//!
//! # Responsibilities
//! - Renders each configured secondary wallpaper surface at its output's clamped logical size and
//!   fractional/integer scale (or clears by detaching when `!wallpaper_visible`).
//! - Renders each configured secondary optical rail surface with guarded finite fade/FFT inputs,
//!   clamped geometry sizes, updated blur/input regions, and temporarily switched text atlas scale.
//!
//! # Non-Responsibilities
//! - Does NOT create/destroy slots (owned by `slots.rs` and `mod.rs`).
//! - Does NOT request continuous `wl_surface::frame` loops (preserves strict Idle 0 FPS).

use std::collections::HashMap;

use niridesk_design::ResolvedTheme;
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_compositor;

use crate::cli::StageEdge;
use crate::egl_device::StageEglContext;
use crate::ffi::text_atlas::TextAtlas;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::rail::{StageRailController, rail_edge_margin_px};

use super::super::RAIL_SHADOW_PAD_PX;
use super::super::dispatch::StageWaylandState;
use super::super::surfaces::{apply_rail_regions, edge_anchor};
use super::geometry::{
    clamp_int_scale, clamp_scale_120, resolve_bg_logical_size, resolve_rail_logical_size,
    safe_phys_size, safe_u32_size, sanitize_fade_factor, sanitize_fft_bins,
    should_render_secondary_surface,
};
use super::slots::SecondarySlot;

/// Re-render active secondary wallpaper surfaces using each output's own scale & dimensions.
pub(super) fn render_secondary_backgrounds(
    bgs: &mut HashMap<u32, SecondarySlot>,
    state: &StageWaylandState,
    egl: &StageEglContext,
    pipeline: &StageGpuPipeline,
    theme: &ResolvedTheme,
    wallpaper_visible: bool,
) {
    if bgs.is_empty() {
        return;
    }
    for (&reg, slot) in bgs {
        if !should_render_secondary_surface(&state.secondary_bg_configured, reg) {
            continue;
        }
        if !wallpaper_visible {
            slot.wl_surface.attach(None, 0, 0);
            slot.wl_surface.commit();
            continue;
        }
        let Some(egl_surf) = slot.egl_surface.as_mut() else {
            continue;
        };
        let (lw, lh) = resolve_bg_logical_size(state, reg);
        let scale_120 = state
            .output_manager
            .get(reg)
            .map_or(120, |o| clamp_scale_120(o.fractional_scale_120));
        let int_scale = state
            .output_manager
            .get(reg)
            .map_or(1, |o| clamp_int_scale(o.integer_scale));
        let (pw, ph) = safe_phys_size(lw, lh, scale_120);
        if egl.make_current(egl_surf).is_err() {
            continue;
        }
        if pw != egl_surf.width() || ph != egl_surf.height() {
            egl.resize_window_surface(egl_surf, pw, ph);
        }
        if let Some(vp) = slot.viewport.as_ref() {
            vp.set_destination(lw, lh);
        } else if state.fractional_mgr.is_none() {
            slot.wl_surface.set_buffer_scale(int_scale);
        }
        pipeline.render_background_surface(egl_surf.width(), egl_surf.height(), theme);
        let _ = egl.swap_buffers(egl_surf);
    }
}

/// Re-render active secondary optical rail surfaces using each output's own scale & dimensions.
// Explicit borrow-split across Wayland/EGL/pipeline/controller/atlas/frame inputs.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_secondary_rails(
    rails: &mut HashMap<u32, SecondarySlot>,
    state: &StageWaylandState,
    compositor: &wl_compositor::WlCompositor,
    qh: &QueueHandle<StageWaylandState>,
    egl: &StageEglContext,
    pipeline: &mut StageGpuPipeline,
    rail_ctrl: &mut StageRailController,
    text_atlas: &mut TextAtlas,
    theme: &ResolvedTheme,
    edge: StageEdge,
    adaptive_fade: f32,
    fft32: &[f32; 32],
) {
    if rails.is_empty() || !rail_ctrl.rail_visible() {
        return;
    }
    let margin = rail_edge_margin_px(theme);
    let safe_fade = sanitize_fade_factor(adaptive_fade);
    let safe_fft = sanitize_fft_bins(fft32);
    for (&reg, slot) in rails {
        if !should_render_secondary_surface(&state.secondary_rail_configured, reg) {
            continue;
        }
        let Some(egl_surf) = slot.egl_surface.as_mut() else {
            continue;
        };
        let (lw, lh) = resolve_rail_logical_size(state, reg, edge);
        let scale_120 = state
            .output_manager
            .get(reg)
            .map_or(120, |o| clamp_scale_120(o.fractional_scale_120));
        let int_scale = state
            .output_manager
            .get(reg)
            .map_or(1, |o| clamp_int_scale(o.integer_scale));
        let scene = rail_ctrl
            .rebuild_scene(theme, edge, lw, lh, margin, RAIL_SHADOW_PAD_PX)
            .clone();
        let (pw, ph) = safe_phys_size(
            scene.geometry.surface_width,
            scene.geometry.surface_height,
            scale_120,
        );
        if egl.make_current(egl_surf).is_err() {
            continue;
        }
        if pw != egl_surf.width() || ph != egl_surf.height() {
            egl.resize_window_surface(egl_surf, pw, ph);
        }
        slot.layer_surface.set_anchor(edge_anchor(edge));
        if edge.is_vertical() {
            slot.layer_surface
                .set_size(safe_u32_size(scene.geometry.surface_width), 0);
        } else {
            slot.layer_surface
                .set_size(0, safe_u32_size(scene.geometry.surface_height));
        }
        slot.layer_surface
            .set_exclusive_zone(scene.geometry.exclusive_zone.max(0));
        if let Some(vp) = slot.viewport.as_ref() {
            vp.set_destination(
                scene.geometry.surface_width.max(1),
                scene.geometry.surface_height.max(1),
            );
        } else if state.fractional_mgr.is_none() {
            slot.wl_surface.set_buffer_scale(int_scale);
        }
        apply_rail_regions(
            state,
            compositor,
            qh,
            &slot.wl_surface,
            slot.blur_effect.as_ref(),
            &scene.geometry,
        );
        let cursor_xy = [
            scene.geometry.rail_width_px.max(0) as f32 * 0.5,
            scene.geometry.surface_height.max(0) as f32 * 0.5,
        ];
        let _ = pipeline.render_rail_surface(
            egl_surf.width(),
            egl_surf.height(),
            &scene.geometry,
            theme,
            safe_fade,
            0.0,
            cursor_xy,
            &safe_fft,
        );
        let prev_scale = text_atlas.scale_120();
        if prev_scale != scale_120 {
            text_atlas.set_scale_120(scale_120);
        }
        pipeline.render_rail_ui_overlay(
            egl_surf.width(),
            egl_surf.height(),
            &scene,
            text_atlas,
            &mut rail_ctrl.icons,
        );
        if prev_scale != scale_120 {
            text_atlas.set_scale_120(prev_scale);
        }
        let _ = egl.swap_buffers(egl_surf);
    }
}
