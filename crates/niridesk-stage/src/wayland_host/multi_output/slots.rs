//! Secondary Wayland/EGL slot lifecycle helpers and guarded `wl_output::release`.
//!
//! # Responsibilities
//! - Owns [`SecondarySlot`] creation and strict drop ordering (`EGLSurface` before Wayland
//!   proxies).
//! - Exposes [`release_wl_output_if_supported`] so removed outputs release cleanly only when
//!   bound at `wl_output` version `>= 3`.
//!
//! # Non-Responsibilities
//! - Does NOT track active slot maps or reconcile policies (owned by `mod.rs`).
//! - Does NOT render frames (owned by `render.rs`).
//!
//! # Safety Invariants
//! - `SecondarySlot::destroy_wayland` asserts `egl_surface.is_none()` before destroying proxies.
//! - Never calls `wl_output::release` on a proxy still referenced by `state.outputs`.

use niridesk_wayland::idle_and_effects::SurfaceBlurEffect;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::WpFractionalScaleV1;
use niridesk_wayland::official::wp_viewporter::wp_viewport::WpViewport;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_client::protocol::{wl_compositor, wl_output, wl_surface};
use wayland_client::{Proxy, QueueHandle};

use crate::cli::StageEdge;
use crate::egl_device::{StageEglContext, StageWindowSurface};

use super::super::dispatch::{ScaleTarget, StageWaylandState, SurfaceKind};
use super::super::surfaces::edge_anchor;
use super::super::{RAIL_NAMESPACE, RAIL_SHADOW_PAD_PX, WALLPAPER_NAMESPACE};
use super::geometry::{
    clamp_rail_exclusive_zone, clamp_rail_thickness, initial_secondary_rail_phys_size,
    safe_phys_size, safe_u32_size, should_release_wl_output,
};

/// Owns all Wayland and optional EGL handles for one secondary per-output layer surface.
///
/// Field declaration order matches reverse teardown order (`egl_surface` drops **before**
/// `wl_surface` and protocol proxies), backed by an idempotent `Drop` impl so early `?` returns,
/// panics, or map overwrites can never trigger a Mesa Wayland-EGL UAF or leak proxies.
pub(super) struct SecondarySlot {
    pub(super) egl_surface: Option<StageWindowSurface>,
    pub(super) frac_scale: Option<WpFractionalScaleV1>,
    pub(super) blur_effect: Option<SurfaceBlurEffect>,
    pub(super) viewport: Option<WpViewport>,
    pub(super) layer_surface: ZwlrLayerSurfaceV1,
    pub(super) wl_surface: wl_surface::WlSurface,
    destroyed: bool,
}

impl SecondarySlot {
    /// Drop the EGL window surface before destroying any underlying Wayland proxy.
    pub(super) fn drop_egl(&mut self) {
        let _ = self.egl_surface.take();
    }

    fn destroy_inner(&mut self) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        // Always destroy EGL surface first, even in release builds where debug_assert is compiled out.
        self.drop_egl();
        if let Some(fs) = self.frac_scale.take() {
            fs.destroy();
        }
        drop(self.blur_effect.take());
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.layer_surface.destroy();
        self.wl_surface.destroy();
    }

    /// Destroy EGL surface (if present) and all Wayland proxies in reverse dependency order.
    pub(super) fn destroy_wayland(mut self) {
        self.destroy_inner();
    }
}

impl Drop for SecondarySlot {
    fn drop(&mut self) {
        self.destroy_inner();
    }
}

/// Send `wl_output::release` only when the compositor bound protocol version `>= 3`.
///
/// Callers must ensure no other active surface or `state.outputs` entry still owns this proxy.
pub(super) fn release_wl_output_if_supported(output: &wl_output::WlOutput) {
    if should_release_wl_output(output.version()) {
        output.release();
    }
}

/// Allocate a secondary `Layer::Background` slot bound to `wl_out`.
pub(super) fn create_secondary_bg_slot(
    state: &StageWaylandState,
    compositor: &wl_compositor::WlCompositor,
    layer_shell: &ZwlrLayerShellV1,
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
        egl_surface: None,
        frac_scale,
        blur_effect: None,
        viewport,
        layer_surface,
        wl_surface,
        destroyed: false,
    };
    let (pw, ph) = state
        .output_manager
        .get(reg)
        .map_or((1920, 1080), |o| {
            safe_phys_size(o.logical_w, o.logical_h, o.fractional_scale_120)
        });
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

/// Allocate a secondary `Layer::Top` optical rail slot bound to `wl_out`.
// Explicit Wayland handles, output registry id, edge geometry, and EGL context for slot creation.
#[allow(clippy::too_many_arguments)]
pub(super) fn create_secondary_rail_slot(
    state: &StageWaylandState,
    compositor: &wl_compositor::WlCompositor,
    layer_shell: &ZwlrLayerShellV1,
    qh: &QueueHandle<StageWaylandState>,
    wl_out: &wl_output::WlOutput,
    reg: u32,
    edge: StageEdge,
    rail_width_px: i32,
    margin_px: i32,
    egl: &StageEglContext,
) -> Result<SecondarySlot, String> {
    let thickness = clamp_rail_thickness(rail_width_px, margin_px, RAIL_SHADOW_PAD_PX);
    let exclusive_zone = clamp_rail_exclusive_zone(rail_width_px, margin_px);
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
        layer_surface.set_size(safe_u32_size(thickness), 0);
    } else {
        layer_surface.set_size(0, safe_u32_size(thickness));
    }
    layer_surface.set_exclusive_zone(exclusive_zone);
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
        egl_surface: None,
        frac_scale,
        blur_effect,
        viewport,
        layer_surface,
        wl_surface,
        destroyed: false,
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
