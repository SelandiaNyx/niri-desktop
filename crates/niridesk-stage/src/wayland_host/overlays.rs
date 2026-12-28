//! Lazy, click-through optical `Micro-OSD` (`niridesk-stage-osd`) and `Rail Tooltip`
//! (`niridesk-stage-tooltip`) `Layer::Overlay` host inside `niridesk-stage`'s single EGL context.
//!
//! # Key Phase 3 / `v0.4.0` Invariants
//! - **Zero idle footprint**: Surfaces are allocated lazily ONLY when shown and destroyed
//!   completely (EGL window surface dropped first, then Wayland proxies) when hidden or expired,
//!   holding **0** swapchain buffers, **0** DMA-BUF FDs, and **0** `wl_surface::frame` callbacks
//!   so `libc::poll()` returns strictly to timeout `-1` (**Idle 0 FPS, 0 CPU ticks**).
//! - **Click-through & zero focus steal**: Strictly `Layer::Overlay`, `KeyboardInteractivity::None`,
//!   `exclusive_zone = -1` for full-width centered `Micro-OSD` (`0` for `Tooltip`), and empty `0×0` input region.

use std::time::{Duration, Instant};

use niridesk_design::ResolvedTheme;
use niridesk_protocol::stage::{StageOsdState, StageTooltipState};
use niridesk_wayland::idle_and_effects::SurfaceBlurEffect;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::WpFractionalScaleV1;
use niridesk_wayland::official::wp_viewporter::wp_viewport::WpViewport;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_client::Proxy;
use wayland_client::protocol::{wl_compositor, wl_surface};
use wayland_client::{EventQueue, QueueHandle};

use crate::cli::StageEdge;
use crate::egl_device::{StageEglContext, StageWindowSurface};
use crate::ffi::text_atlas::TextAtlas;
use crate::gpu_pipeline::StageGpuPipeline;
use crate::overlay_layout::{
    OSD_SURFACE_HEIGHT_PX, build_osd_scene_in_width, build_tooltip_scene,
    compute_stage_osd_bottom_margin,
};
use crate::rail::TrayIconCache;

use super::SQUIRCLE_P;
use super::dispatch::{ScaleTarget, StageWaylandState, SurfaceKind};
use super::multi_output::{clamp_scale_120, safe_phys_size, safe_u32_size};

pub(super) const OSD_NAMESPACE: &str = "niridesk-stage-osd";
pub(super) const TOOLTIP_NAMESPACE: &str = "niridesk-stage-tooltip";

struct OverlaySurfaceSlot {
    wl_surface: wl_surface::WlSurface,
    layer_surface: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    frac_scale: Option<WpFractionalScaleV1>,
    blur_effect: Option<SurfaceBlurEffect>,
    egl_surface: Option<StageWindowSurface>,
}

impl OverlaySurfaceSlot {
    fn drop_egl(&mut self) {
        let _ = self.egl_surface.take();
    }

    fn destroy_wayland(self) {
        debug_assert!(
            self.egl_surface.is_none(),
            "EGL surface must be destroyed strictly before Wayland proxies"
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

/// Manages lazy `niridesk-stage-osd` and `niridesk-stage-tooltip` `Layer::Overlay` slots.
#[derive(Default)]
pub(super) struct StageOverlayHost {
    osd: Option<OverlaySurfaceSlot>,
    tooltip: Option<OverlaySurfaceSlot>,
    osd_hide_deadline: Option<Instant>,
}

impl StageOverlayHost {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn is_osd_visible(&self) -> bool {
        self.osd.is_some()
    }

    pub(super) fn is_tooltip_visible(&self) -> bool {
        self.tooltip.is_some()
    }

    /// Remaining poll timeout (`ms`) while an OSD auto-hide deadline is armed; `None` when idle.
    pub(super) fn next_poll_timeout_ms(&self, now: Instant) -> Option<i32> {
        let deadline = self.osd_hide_deadline?;
        let rem = deadline.saturating_duration_since(now);
        Some(rem.as_millis().clamp(1, i32::MAX as u128) as i32)
    }

    /// Tear down the OSD overlay if its auto-dismiss timer elapsed.
    pub(super) fn expire_if_due(&mut self, now: Instant) -> bool {
        if let Some(deadline) = self.osd_hide_deadline
            && now >= deadline
        {
            self.hide_osd();
            return true;
        }
        false
    }

    /// Immediately destroy the OSD overlay surface and clear its timer.
    pub(super) fn hide_osd(&mut self) {
        self.osd_hide_deadline = None;
        if let Some(mut slot) = self.osd.take() {
            slot.drop_egl();
            slot.destroy_wayland();
        }
    }

    /// Immediately destroy the tooltip overlay surface.
    pub(super) fn hide_tooltip(&mut self) {
        if let Some(mut slot) = self.tooltip.take() {
            slot.drop_egl();
            slot.destroy_wayland();
        }
    }

    /// Present or update the click-through optical `Micro-OSD` pill centered in a full-width strip
    /// (`exclusive_zone = -1`, zero horizontal resize race across rapid payload updates).
    // Explicit borrow-split across Wayland queue/compositor, EGL, pipeline, text atlas, and icon cache.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_osd(
        &mut self,
        osd_state: &StageOsdState,
        theme: &ResolvedTheme,
        rail_ctx: (StageEdge, bool, i32),
        state: &mut StageWaylandState,
        eq: &mut EventQueue<StageWaylandState>,
        qh: &QueueHandle<StageWaylandState>,
        compositor: &wl_compositor::WlCompositor,
        egl: &StageEglContext,
        pipeline: &mut StageGpuPipeline,
        text_atlas: &mut TextAtlas,
        icons: &mut TrayIconCache,
    ) -> Result<(), String> {
        let clean = osd_state.sanitized();
        let (edge, rail_visible, rail_ez) = rail_ctx;
        let bottom_margin = compute_stage_osd_bottom_margin(clean.bottom_margin_px, edge, rail_visible, rail_ez);
        let osd_anchor = Anchor::Bottom | Anchor::Left | Anchor::Right;
        if self.osd.is_none() || state.osd_closed {
            self.hide_osd();
            (state.osd_closed, state.osd_configured) = (false, false);
            (state.osd_logical_w, state.osd_logical_h) = (0, 0);
            state.osd_scale_120 = clamp_scale_120(state.fractional_scale_120);
            let slot = create_overlay_slot(
                state, eq, qh, compositor, OSD_NAMESPACE, SurfaceKind::Osd, ScaleTarget::Osd,
                osd_anchor, -1, [0, 0, bottom_margin, 0], 0, OSD_SURFACE_HEIGHT_PX, egl,
            )?;
            self.osd = Some(slot);
        } else if let Some(slot) = self.osd.as_ref() {
            slot.layer_surface.set_margin(0, 0, bottom_margin, 0);
        }
        let vp_w = if state.osd_logical_w > 0 { state.osd_logical_w } else { state.bg_logical_w };
        let scene = build_osd_scene_in_width(&clean, theme, Some(vp_w));
        if let Some(slot) = self.osd.as_mut() {
            let scale_120 = clamp_scale_120(state.osd_scale_120);
            render_overlay_once(
                slot, &scene, theme, scale_120, state.blur_supported,
                compositor, qh, egl, pipeline, text_atlas, icons,
            )?;
        }
        self.osd_hide_deadline = Some(Instant::now() + Duration::from_millis(u64::from(clean.timeout_ms)));
        Ok(())
    }

    /// Present or glide-update the click-through optical `Rail Tooltip` pill with 1 swap.
    // Explicit borrow-split across Wayland queue/compositor, EGL, pipeline, text atlas, and icon cache.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_tooltip(
        &mut self,
        tip_state: &StageTooltipState,
        theme: &ResolvedTheme,
        state: &mut StageWaylandState,
        eq: &mut EventQueue<StageWaylandState>,
        qh: &QueueHandle<StageWaylandState>,
        compositor: &wl_compositor::WlCompositor,
        egl: &StageEglContext,
        pipeline: &mut StageGpuPipeline,
        text_atlas: &mut TextAtlas,
        icons: &mut TrayIconCache,
    ) -> Result<(), String> {
        let (scene, placement) = build_tooltip_scene(tip_state, theme);
        let anchor = match placement.edge {
            StageEdge::Top => Anchor::Top | Anchor::Left,
            StageEdge::Bottom => Anchor::Bottom | Anchor::Left,
            StageEdge::Left => Anchor::Left | Anchor::Top,
            StageEdge::Right => Anchor::Right | Anchor::Top,
        };

        if self.tooltip.is_none() || state.tooltip_closed {
            self.hide_tooltip();
            state.tooltip_closed = false;
            state.tooltip_configured = false;
            state.tooltip_scale_120 = clamp_scale_120(state.fractional_scale_120);
            let slot = create_overlay_slot(
                state, eq, qh, compositor, TOOLTIP_NAMESPACE, SurfaceKind::Tooltip,
                ScaleTarget::Tooltip, anchor, 0, placement.margins,
                placement.surface_w, placement.surface_h, egl,
            )?;
            self.tooltip = Some(slot);
        } else if let Some(slot) = self.tooltip.as_ref() {
            slot.layer_surface.set_anchor(anchor);
            slot.layer_surface.set_margin(
                placement.margins[0],
                placement.margins[1],
                placement.margins[2],
                placement.margins[3],
            );
            slot.layer_surface.set_size(
                safe_u32_size(placement.surface_w.max(16)),
                safe_u32_size(placement.surface_h.max(16)),
            );
        }

        if let Some(slot) = self.tooltip.as_mut() {
            let scale_120 = clamp_scale_120(state.tooltip_scale_120);
            render_overlay_once(
                slot,
                &scene,
                theme,
                scale_120,
                state.blur_supported,
                compositor,
                qh,
                egl,
                pipeline,
                text_atlas,
                icons,
            )?;
        }
        Ok(())
    }

    /// Destroy all live EGL window surfaces strictly BEFORE dropping `StageEglContext`.
    pub(super) fn destroy_egl_surfaces(&mut self) {
        if let Some(slot) = self.osd.as_mut() {
            slot.drop_egl();
        }
        if let Some(slot) = self.tooltip.as_mut() {
            slot.drop_egl();
        }
    }

    /// Destroy all live Wayland proxies strictly BEFORE disconnecting `Connection`.
    pub(super) fn destroy_wayland_objects(&mut self) {
        self.osd_hide_deadline = None;
        if let Some(slot) = self.osd.take() {
            slot.destroy_wayland();
        }
        if let Some(slot) = self.tooltip.take() {
            slot.destroy_wayland();
        }
    }
}

// Explicit Wayland/layer-shell placement parameters and EGL context for overlay surface creation.
#[allow(clippy::too_many_arguments)]
fn create_overlay_slot(
    state: &mut StageWaylandState,
    eq: &mut EventQueue<StageWaylandState>,
    qh: &QueueHandle<StageWaylandState>,
    compositor: &wl_compositor::WlCompositor,
    namespace: &str,
    kind: SurfaceKind,
    scale_target: ScaleTarget,
    anchor: Anchor,
    exclusive_zone: i32,
    margins: [i32; 4],
    logical_w: i32,
    logical_h: i32,
    egl: &StageEglContext,
) -> Result<OverlaySurfaceSlot, String> {
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or_else(|| "compositor missing zwlr_layer_shell_v1".to_string())?;
    let wl_surface = compositor.create_surface(qh, ());
    let empty_region = compositor.create_region(qh, ());
    wl_surface.set_input_region(Some(&empty_region));
    empty_region.destroy();

    let layer_surface = layer_shell.get_layer_surface(
        &wl_surface,
        None,
        Layer::Overlay,
        namespace.to_string(),
        qh,
        kind,
    );
    layer_surface.set_anchor(anchor);
    layer_surface.set_margin(margins[0], margins[1], margins[2], margins[3]);
    let req_w = if anchor.contains(Anchor::Left | Anchor::Right) {
        0
    } else {
        safe_u32_size(logical_w.max(16))
    };
    layer_surface.set_size(req_w, safe_u32_size(logical_h.max(16)));
    layer_surface.set_exclusive_zone(exclusive_zone);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);

    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
    let frac_scale = state
        .fractional_mgr
        .as_ref()
        .map(|fm| fm.get_fractional_scale(&wl_surface, qh, scale_target));
    let blur_effect = state
        .bg_effect_mgr
        .as_ref()
        .map(|mgr| SurfaceBlurEffect::bind(mgr, &wl_surface, qh));

    let mut slot = OverlaySurfaceSlot {
        wl_surface,
        layer_surface,
        viewport,
        frac_scale,
        blur_effect,
        egl_surface: None,
    };

    slot.wl_surface.commit();
    let mut configured_ok = false;
    for _ in 0..3 {
        let _ = eq.roundtrip(state);
        let (ready, closed) = match kind {
            SurfaceKind::Osd => (state.osd_configured, state.osd_closed),
            SurfaceKind::Tooltip => (state.tooltip_configured, state.tooltip_closed),
            _ => (true, false),
        };
        if closed {
            configured_ok = false;
            break;
        }
        if ready {
            configured_ok = true;
            break;
        }
    }
    if !configured_ok {
        slot.destroy_wayland();
        return Err(format!("overlay surface '{namespace}' failed to configure cleanly"));
    }

    let scale_120 = match kind {
        SurfaceKind::Osd => clamp_scale_120(state.osd_scale_120),
        SurfaceKind::Tooltip => clamp_scale_120(state.tooltip_scale_120),
        _ => clamp_scale_120(state.fractional_scale_120),
    };
    let init_w = match kind {
        SurfaceKind::Osd if state.osd_logical_w > 0 => state.osd_logical_w,
        _ if logical_w > 0 => logical_w,
        _ => state.bg_logical_w.max(16),
    };
    let (pw, ph) = safe_phys_size(init_w, logical_h.max(16), scale_120);
    // SAFETY: `wl_surface` is owned by `slot` and outlives `egl_surface`; on error
    // `slot.destroy_wayland()` releases all Wayland proxies before returning.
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

// Explicit borrow-split across overlay slot, scene, Wayland/EGL handles, pipeline, atlas, and icon cache.
#[allow(clippy::too_many_arguments)]
fn render_overlay_once(
    slot: &mut OverlaySurfaceSlot,
    scene: &crate::rail::RailSceneLayout,
    theme: &ResolvedTheme,
    scale_120: u32,
    blur_supported: bool,
    compositor: &wl_compositor::WlCompositor,
    qh: &QueueHandle<StageWaylandState>,
    egl: &StageEglContext,
    pipeline: &mut StageGpuPipeline,
    text_atlas: &mut TextAtlas,
    icons: &mut TrayIconCache,
) -> Result<(), String> {
    let Some(egl_surf) = slot.egl_surface.as_mut() else {
        return Ok(());
    };
    let scale_120 = clamp_scale_120(scale_120);
    let log_w = scene.geometry.surface_width.clamp(1, 16_384);
    let log_h = scene.geometry.surface_height.clamp(1, 16_384);
    let (pw, ph) = safe_phys_size(log_w, log_h, scale_120);

    egl.make_current(egl_surf)?;
    if pw != egl_surf.width() || ph != egl_surf.height() {
        egl.resize_window_surface(egl_surf, pw, ph);
    }
    if let Some(vp) = slot.viewport.as_ref() {
        vp.set_destination(log_w, log_h);
    } else {
        let int_scale = (scale_120.saturating_add(60) / 120).clamp(1, 4) as i32;
        slot.wl_surface.set_buffer_scale(int_scale);
    }
    if let Some(effect) = slot.blur_effect.as_ref()
        && blur_supported
    {
        let converted: Vec<niridesk_wayland::idle_and_effects::BlurRegionRect> = scene
            .geometry
            .build_squircle_blur_rects(SQUIRCLE_P)
            .into_iter()
            .map(|r| niridesk_wayland::idle_and_effects::BlurRegionRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            })
            .collect();
        effect.set_blur_region(compositor, qh, &converted);
    }

    let cursor_xy = scene.geometry.pills.first().map_or(
        [log_w as f32 * 0.5, log_h as f32 * 0.5],
        |p| [p.rect.x as f32 + p.rect.width as f32 * 0.5, p.rect.y as f32 + p.rect.height as f32 * 0.5],
    );
    let zero_fft = [0.0_f32; 32];
    let _ = pipeline.render_rail_surface(
        egl_surf.width(),
        egl_surf.height(),
        &scene.geometry,
        theme,
        1.0,
        0.0,
        cursor_xy,
        &zero_fft,
    );
    let prev_scale = text_atlas.scale_120();
    if prev_scale != scale_120 {
        text_atlas.set_scale_120(scale_120);
    }
    pipeline.render_rail_ui_overlay(egl_surf.width(), egl_surf.height(), scene, text_atlas, icons);
    if prev_scale != scale_120 {
        text_atlas.set_scale_120(prev_scale);
    }
    egl.swap_buffers(egl_surf)?;
    Ok(())
}
