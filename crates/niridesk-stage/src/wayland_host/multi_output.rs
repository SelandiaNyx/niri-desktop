//! Per-output secondary Wayland surface host (`Layer::Background` + optional `Layer::Top` rail)
//! driven by [`crate::output_manager::OutputManager`] (`v0.4.0`).
//!
//! # Key Guarantees
//! - Allocates **0** extra surfaces on single-output compositors.
//! - Reconciles cleanly on `wl_output` hotplug or `StageRequest::SetOutputPolicy`.
//! - Destroys every EGL window surface strictly BEFORE `StageEglContext` drops, and every
//!   Wayland proxy strictly BEFORE `Connection` drops.

use std::collections::HashMap;

use niridesk_design::ResolvedTheme;
use niridesk_wayland::idle_and_effects::SurfaceBlurEffect;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::WpFractionalScaleV1;
use niridesk_wayland::official::wp_viewporter::wp_viewport::WpViewport;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_client::Proxy;
use wayland_client::protocol::{wl_compositor, wl_output, wl_surface};
use wayland_client::QueueHandle;

use crate::cli::StageEdge;
use crate::egl_device::{StageEglContext, StageWindowSurface};
use crate::ffi::text_atlas::TextAtlas;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::rail::{StageRailController, rail_edge_margin_px};

use super::dispatch::{ScaleTarget, StageWaylandState, SurfaceKind};
use super::surfaces::{apply_rail_regions, edge_anchor};
use super::{RAIL_NAMESPACE, RAIL_SHADOW_PAD_PX, WALLPAPER_NAMESPACE};

struct SecondarySlot {
    wl_surface: wl_surface::WlSurface,
    layer_surface: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    frac_scale: Option<WpFractionalScaleV1>,
    blur_effect: Option<SurfaceBlurEffect>,
    egl_surface: Option<StageWindowSurface>,
}

impl SecondarySlot {
    fn drop_egl(&mut self) {
        let _ = self.egl_surface.take();
    }

    fn destroy_wayland(self) {
        debug_assert!(
            self.egl_surface.is_none(),
            "secondary EGL surface must drop before Wayland proxies"
        );
        if let Some(fs) = self.frac_scale {
            fs.destroy();
        }
        drop(self.blur_effect);
        if let Some(vp) = self.viewport {
            vp.destroy();
        }
        self.layer_surface.destroy();
        self.wl_surface.destroy();
    }
}

/// Manages secondary per-output `Layer::Background` and `Layer::Top` surfaces beyond primary.
#[derive(Default)]
pub(super) struct SecondaryOutputHost {
    bgs: HashMap<u32, SecondarySlot>,
    rails: HashMap<u32, SecondarySlot>,
}

impl SecondaryOutputHost {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Return `true` when at least one secondary background or rail surface is active.
    pub(super) fn has_secondary_surfaces(&self) -> bool {
        !self.bgs.is_empty() || !self.rails.is_empty()
    }

    /// Reconcile secondary surfaces against `state.output_manager`. Returns `true` if any surface
    /// was added or removed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reconcile(
        &mut self,
        state: &mut StageWaylandState,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<StageWaylandState>,
        egl: &StageEglContext,
        edge: StageEdge,
        enable_rails: bool,
        rail_width_px: i32,
        margin_px: i32,
    ) -> bool {
        let mut changed = false;

        // First tear down any secondary surfaces explicitly closed by the compositor.
        for reg in state.secondary_bg_closed.drain() {
            if let Some(mut slot) = self.bgs.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_bg_configured.remove(&reg);
            state.secondary_bg_sizes.remove(&reg);
        }
        for reg in state.secondary_rail_closed.drain() {
            if let Some(mut slot) = self.rails.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_rail_configured.remove(&reg);
            state.secondary_rail_sizes.remove(&reg);
        }

        let primary_reg = state.output_manager.primary_registry_name();
        let active_bg: Vec<u32> = self.bgs.keys().copied().collect();
        let active_rail: Vec<u32> = self.rails.keys().copied().collect();
        let plan = state
            .output_manager
            .reconcile_secondary_surfaces(primary_reg, &active_bg, &active_rail);

        for reg in plan.bg_to_remove {
            if let Some(mut slot) = self.bgs.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_bg_configured.remove(&reg);
            state.secondary_bg_sizes.remove(&reg);
        }
        for reg in plan.rail_to_remove {
            if let Some(mut slot) = self.rails.remove(&reg) {
                slot.drop_egl();
                slot.destroy_wayland();
                changed = true;
            }
            state.secondary_rail_configured.remove(&reg);
            state.secondary_rail_sizes.remove(&reg);
        }
        if !enable_rails && !self.rails.is_empty() {
            for (reg, mut slot) in self.rails.drain() {
                slot.drop_egl();
                slot.destroy_wayland();
                state.secondary_rail_configured.remove(&reg);
                state.secondary_rail_sizes.remove(&reg);
                changed = true;
            }
        }

        let Some(layer_shell) = state.layer_shell.clone() else {
            return changed;
        };

        let bg_targets: Vec<(u32, wl_output::WlOutput)> = plan
            .bg_to_add
            .into_iter()
            .filter_map(|reg| {
                state
                    .outputs
                    .iter()
                    .find(|(n, _)| *n == reg)
                    .map(|(_, o)| (reg, o.clone()))
            })
            .collect();
        for (reg, wl_out) in bg_targets {
            if let Ok(slot) =
                create_secondary_bg_slot(state, compositor, &layer_shell, qh, &wl_out, reg, egl)
            {
                state.secondary_bg_configured.insert(reg, false);
                self.bgs.insert(reg, slot);
                changed = true;
            }
        }
        if enable_rails {
            let rail_targets: Vec<(u32, wl_output::WlOutput)> = plan
                .rail_to_add
                .into_iter()
                .filter_map(|reg| {
                    state
                        .outputs
                        .iter()
                        .find(|(n, _)| *n == reg)
                        .map(|(_, o)| (reg, o.clone()))
                })
                .collect();
            for (reg, wl_out) in rail_targets {
                if let Ok(slot) = create_secondary_rail_slot(
                    state,
                    compositor,
                    &layer_shell,
                    qh,
                    &wl_out,
                    reg,
                    edge,
                    rail_width_px,
                    margin_px,
                    egl,
                ) {
                    state.secondary_rail_configured.insert(reg, false);
                    self.rails.insert(reg, slot);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Re-render active secondary wallpaper surfaces using each output's own scale & dimensions.
    pub(super) fn render_backgrounds(
        &mut self,
        state: &StageWaylandState,
        egl: &StageEglContext,
        pipeline: &StageGpuPipeline,
        theme: &ResolvedTheme,
        wallpaper_visible: bool,
    ) {
        if self.bgs.is_empty() {
            return;
        }
        for (&reg, slot) in &mut self.bgs {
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
            let (lw, lh) = state
                .secondary_bg_sizes
                .get(&reg)
                .copied()
                .or_else(|| state.output_manager.get(reg).map(|o| (o.logical_w, o.logical_h)))
                .unwrap_or((1920, 1080));
            let scale_120 = state
                .output_manager
                .get(reg)
                .map_or(120, |o| o.fractional_scale_120.max(60));
            let int_scale = state
                .output_manager
                .get(reg)
                .map_or(1, |o| o.integer_scale.clamp(1, 4));
            let s = f64::from(scale_120) / 120.0;
            let pw = (f64::from(lw.max(1)) * s).round().max(1.0) as i32;
            let ph = (f64::from(lh.max(1)) * s).round().max(1.0) as i32;
            if egl.make_current(egl_surf).is_err() {
                continue;
            }
            if pw != egl_surf.width() || ph != egl_surf.height() {
                egl.resize_window_surface(egl_surf, pw, ph);
            }
            if let Some(vp) = slot.viewport.as_ref() {
                vp.set_destination(lw.max(1), lh.max(1));
            } else if state.fractional_mgr.is_none() {
                slot.wl_surface.set_buffer_scale(int_scale);
            }
            pipeline.render_background_surface(egl_surf.width(), egl_surf.height(), theme);
            let _ = egl.swap_buffers(egl_surf);
        }
    }

    /// Re-render active secondary optical rail surfaces using each output's own scale & dimensions.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_rails(
        &mut self,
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
        if self.rails.is_empty() || !rail_ctrl.rail_visible() {
            return;
        }
        let margin = rail_edge_margin_px(theme);
        for (&reg, slot) in &mut self.rails {
            if !should_render_secondary_surface(&state.secondary_rail_configured, reg) {
                continue;
            }
            let Some(egl_surf) = slot.egl_surface.as_mut() else {
                continue;
            };
            let (out_w, out_h) = state
                .output_manager
                .get(reg)
                .map_or((1920, 1080), |o| (o.logical_w.max(320), o.logical_h.max(240)));
            let (lw, lh) = match state.secondary_rail_sizes.get(&reg).copied() {
                Some((_, rh)) if edge.is_vertical() && rh > 0 => (out_w, rh.max(240)),
                Some((rw, _)) if !edge.is_vertical() && rw > 0 => (rw.max(320), out_h),
                _ => (out_w, out_h),
            };
            let scale_120 = state
                .output_manager
                .get(reg)
                .map_or(120, |o| o.fractional_scale_120.max(60));
            let int_scale = state
                .output_manager
                .get(reg)
                .map_or(1, |o| o.integer_scale.clamp(1, 4));
            let scene = rail_ctrl
                .rebuild_scene(theme, edge, lw, lh, margin, RAIL_SHADOW_PAD_PX)
                .clone();
            let s = f64::from(scale_120) / 120.0;
            let pw = (f64::from(scene.geometry.surface_width.max(1)) * s)
                .round()
                .max(1.0) as i32;
            let ph = (f64::from(scene.geometry.surface_height.max(1)) * s)
                .round()
                .max(1.0) as i32;
            if egl.make_current(egl_surf).is_err() {
                continue;
            }
            if pw != egl_surf.width() || ph != egl_surf.height() {
                egl.resize_window_surface(egl_surf, pw, ph);
            }
            slot.layer_surface.set_anchor(edge_anchor(edge));
            if edge.is_vertical() {
                slot.layer_surface
                    .set_size(scene.geometry.surface_width as u32, 0);
            } else {
                slot.layer_surface
                    .set_size(0, scene.geometry.surface_height as u32);
            }
            slot.layer_surface
                .set_exclusive_zone(scene.geometry.exclusive_zone);
            if let Some(vp) = slot.viewport.as_ref() {
                vp.set_destination(scene.geometry.surface_width, scene.geometry.surface_height);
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
                scene.geometry.rail_width_px as f32 * 0.5,
                scene.geometry.surface_height as f32 * 0.5,
            ];
            let _ = pipeline.render_rail_surface(
                egl_surf.width(),
                egl_surf.height(),
                &scene.geometry,
                theme,
                adaptive_fade,
                0.0,
                cursor_xy,
                fft32,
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

    pub(super) fn destroy_egl_surfaces(&mut self) {
        for slot in self.rails.values_mut() {
            slot.drop_egl();
        }
        for slot in self.bgs.values_mut() {
            slot.drop_egl();
        }
    }

    pub(super) fn destroy_wayland_objects(&mut self) {
        for (_, slot) in self.rails.drain() {
            slot.destroy_wayland();
        }
        for (_, slot) in self.bgs.drain() {
            slot.destroy_wayland();
        }
    }
}

fn create_secondary_bg_slot(
    state: &StageWaylandState,
    compositor: &wl_compositor::WlCompositor,
    layer_shell: &niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::ZwlrLayerShellV1,
    qh: &QueueHandle<StageWaylandState>,
    wl_out: &wl_output::WlOutput,
    reg: u32,
    egl: &StageEglContext,
) -> Result<SecondarySlot, String> {
    let wl_surface = compositor.create_surface(qh, ());
    let empty_region = compositor.create_region(qh, ());
    wl_surface.set_input_region(Some(&empty_region));
    empty_region.destroy();
    let layer_surface = layer_shell.get_layer_surface(
        &wl_surface,
        Some(wl_out),
        Layer::Background,
        WALLPAPER_NAMESPACE.to_string(),
        qh,
        SurfaceKind::SecondaryBg(reg),
    );
    layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer_surface.set_size(0, 0);
    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
    let frac_scale = state
        .fractional_mgr
        .as_ref()
        .map(|fm| fm.get_fractional_scale(&wl_surface, qh, ScaleTarget::Secondary(reg)));
    wl_surface.commit();

    let mut slot = SecondarySlot {
        wl_surface,
        layer_surface,
        viewport,
        frac_scale,
        blur_effect: None,
        egl_surface: None,
    };
    let (pw, ph) = state
        .output_manager
        .get(reg)
        .map_or((1920, 1080), |o| o.phys_size(o.logical_w, o.logical_h));
    // SAFETY: `wl_surface` outlives `egl_surface` inside `SecondarySlot`, and on error
    // `destroy_wayland()` releases all Wayland proxies before returning.
    match unsafe { egl.create_window_surface(slot.wl_surface.id().as_ptr().cast(), pw, ph) } {
        Ok(egl_surface) => {
            slot.egl_surface = Some(egl_surface);
            Ok(slot)
        }
        Err(err) => {
            slot.destroy_wayland();
            Err(err)
        }
    }
}

pub(super) fn should_render_secondary_surface(
    configured_map: &HashMap<u32, bool>,
    reg: u32,
) -> bool {
    configured_map.get(&reg).copied().unwrap_or(false)
}

pub(super) fn initial_secondary_rail_phys_size(
    desc: Option<&crate::output_manager::OutputDescriptor>,
    edge: StageEdge,
    thickness: i32,
) -> (i32, i32) {
    let t = thickness.max(16);
    match desc {
        Some(o) if edge.is_vertical() => o.phys_size(t, o.logical_h.max(240)),
        Some(o) => o.phys_size(o.logical_w.max(320), t),
        None if edge.is_vertical() => (t, 1080),
        None => (1920, t),
    }
}

#[allow(clippy::too_many_arguments)]
fn create_secondary_rail_slot(
    state: &StageWaylandState,
    compositor: &wl_compositor::WlCompositor,
    layer_shell: &niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::ZwlrLayerShellV1,
    qh: &QueueHandle<StageWaylandState>,
    wl_out: &wl_output::WlOutput,
    reg: u32,
    edge: StageEdge,
    rail_width_px: i32,
    margin_px: i32,
    egl: &StageEglContext,
) -> Result<SecondarySlot, String> {
    let thickness = (rail_width_px + margin_px + RAIL_SHADOW_PAD_PX).max(16);
    let wl_surface = compositor.create_surface(qh, ());
    let layer_surface = layer_shell.get_layer_surface(
        &wl_surface,
        Some(wl_out),
        Layer::Top,
        RAIL_NAMESPACE.to_string(),
        qh,
        SurfaceKind::SecondaryRail(reg),
    );
    layer_surface.set_anchor(edge_anchor(edge));
    if edge.is_vertical() {
        layer_surface.set_size(thickness as u32, 0);
    } else {
        layer_surface.set_size(0, thickness as u32);
    }
    layer_surface.set_exclusive_zone(rail_width_px + margin_px);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
    let frac_scale = state
        .fractional_mgr
        .as_ref()
        .map(|fm| fm.get_fractional_scale(&wl_surface, qh, ScaleTarget::Secondary(reg)));
    let blur_effect = state
        .bg_effect_mgr
        .as_ref()
        .map(|mgr| SurfaceBlurEffect::bind(mgr, &wl_surface, qh));
    wl_surface.commit();

    let mut slot = SecondarySlot {
        wl_surface,
        layer_surface,
        viewport,
        frac_scale,
        blur_effect,
        egl_surface: None,
    };
    let (pw, ph) = initial_secondary_rail_phys_size(state.output_manager.get(reg), edge, thickness);
    // SAFETY: `wl_surface` outlives `egl_surface` inside `SecondarySlot`, and on error
    // `destroy_wayland()` releases all Wayland proxies before returning.
    match unsafe { egl.create_window_surface(slot.wl_surface.id().as_ptr().cast(), pw, ph) } {
        Ok(egl_surface) => {
            slot.egl_surface = Some(egl_surface);
            Ok(slot)
        }
        Err(err) => {
            slot.destroy_wayland();
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output_manager::OutputDescriptor;

    #[test]
    fn secondary_configure_gate_blocks_unconfigured_and_closed_outputs() {
        let mut map = HashMap::new();
        assert!(!should_render_secondary_surface(&map, 7));
        map.insert(7, false);
        assert!(!should_render_secondary_surface(&map, 7));
        map.insert(7, true);
        assert!(should_render_secondary_surface(&map, 7));
    }

    #[test]
    fn initial_secondary_rail_phys_size_scales_per_output_dimensions() {
        let mut desc = OutputDescriptor::new(2);
        desc.logical_w = 2560;
        desc.logical_h = 1440;
        desc.fractional_scale_120 = 150; // 1.25x

        assert_eq!(
            initial_secondary_rail_phys_size(Some(&desc), StageEdge::Left, 80),
            (100, 1800)
        );
        assert_eq!(
            initial_secondary_rail_phys_size(Some(&desc), StageEdge::Bottom, 80),
            (3200, 100)
        );
        assert_eq!(
            initial_secondary_rail_phys_size(None, StageEdge::Right, 80),
            (80, 1080)
        );
    }
}
