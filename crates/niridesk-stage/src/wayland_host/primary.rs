//! The pair of layer roles on the output used for main rendering. The output
//! of a layer-shell role is immutable, so a policy change needs a fresh pair.
//! EGL windows live in DaemonRuntime and must retire before these proxies.
//! With no monitors we retain only the unroled background GL target, allowing
//! IPC/theme updates without swapping or reopening a different GPU.

use super::dispatch::{FeedbackSource, ScaleTarget, StageWaylandState, SurfaceKind};
use super::multi_output::safe_u32_size;
use super::surfaces::edge_anchor;
use super::{RAIL_NAMESPACE, WALLPAPER_NAMESPACE};
use crate::cli::StageEdge;
use niridesk_wayland::idle_and_effects::SurfaceBlurEffect;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::WpFractionalScaleV1;
use niridesk_wayland::official::wp_viewporter::wp_viewport::WpViewport;
use niridesk_wayland::official::zwp_linux_dmabuf_v1::zwp_linux_dmabuf_feedback_v1::ZwpLinuxDmabufFeedbackV1;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_compositor, wl_surface};

#[derive(Clone, Copy)]
pub(super) struct RailBinding {
    pub edge: StageEdge,
    pub rail_width_px: i32,
    pub margin_px: i32,
    pub shadow_pad_px: i32,
    pub exclusive_zone_override: Option<i32>,
}

pub(super) enum MainRole {
    /// The GL context needs a current native window for texture uploads even
    /// while another renderer owns all background layers. Never commit it.
    Backing,
    Wallpaper,
    Rail(RailBinding),
}

pub(super) struct PrimaryLayer {
    pub(super) surface: wl_surface::WlSurface,
    pub(super) layer: Option<ZwlrLayerSurfaceV1>,
    pub(super) viewport: Option<WpViewport>,
    pub(super) blur: Option<SurfaceBlurEffect>,
    scale: Option<WpFractionalScaleV1>,
}

impl PrimaryLayer {
    pub(super) fn create(
        state: &StageWaylandState,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<StageWaylandState>,
        registry: u32,
        role: MainRole,
    ) -> Result<Self, String> {
        // The focused monitor can change between registry enumeration and
        // commit. Always pass this exact output to get_layer_surface.
        let (_, target) = state
            .outputs
            .iter()
            .find(|(id, _)| *id == registry)
            .ok_or_else(|| "Wayland output is no longer present".to_string())?;
        let shell = state
            .layer_shell
            .as_ref()
            .ok_or_else(|| "compositor missing required zwlr_layer_shell_v1".to_string())?;
        let surface = compositor.create_surface(qh, ());
        let mut blur = None;
        let layer = match role {
            MainRole::Backing => {
                return Ok(Self {
                    surface,
                    layer: None,
                    viewport: None,
                    blur,
                    scale: None,
                });
            }
            MainRole::Wallpaper => {
                let empty = compositor.create_region(qh, ());
                surface.set_input_region(Some(&empty));
                empty.destroy();
                let layer = shell.get_layer_surface(
                    &surface,
                    Some(target),
                    Layer::Background,
                    WALLPAPER_NAMESPACE.to_string(),
                    qh,
                    SurfaceKind::Background,
                );
                layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
                layer.set_exclusive_zone(-1);
                layer.set_size(0, 0);
                layer
            }
            MainRole::Rail(binding) => {
                let layer = shell.get_layer_surface(
                    &surface,
                    Some(target),
                    Layer::Top,
                    RAIL_NAMESPACE.to_string(),
                    qh,
                    SurfaceKind::Rail,
                );
                let RailBinding {
                    edge,
                    rail_width_px,
                    margin_px,
                    shadow_pad_px,
                    exclusive_zone_override,
                } = binding;
                let zone = rail_width_px.saturating_add(margin_px);
                let thickness = safe_u32_size(zone.saturating_add(shadow_pad_px).max(16));
                layer.set_anchor(edge_anchor(edge));
                if edge.is_vertical() {
                    layer.set_size(thickness, 0);
                } else {
                    layer.set_size(0, thickness);
                }
                layer.set_exclusive_zone(exclusive_zone_override.unwrap_or(zone));
                blur = state
                    .bg_effect_mgr
                    .as_ref()
                    .map(|mgr| SurfaceBlurEffect::bind(mgr, &surface, qh));
                layer
            }
        };
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        let viewport = state
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&surface, qh, ()));
        // Either role can be hidden independently. Both are bound to the
        // same output and must keep receiving scale changes on their own.
        let scale = state
            .fractional_mgr
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&surface, qh, ScaleTarget::Primary));
        surface.commit();
        Ok(Self {
            surface,
            layer: Some(layer),
            viewport,
            blur,
            scale,
        })
    }

    /// Destroy the layer role, but not the surface consumed by EGL. When
    /// showing again always build a fresh wl_surface and wait for configure.
    pub(super) fn retire_role(&mut self) {
        if let Some(scale) = self.scale.take() {
            scale.destroy();
        }
        drop(self.blur.take());
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        if let Some(layer) = self.layer.take() {
            layer.destroy();
        }
    }
}

impl Drop for PrimaryLayer {
    fn drop(&mut self) {
        self.retire_role();
        self.surface.destroy();
    }
}

pub(super) struct PrimaryLayers {
    pub(super) bg: PrimaryLayer,
    pub(super) rail: Option<PrimaryLayer>,
    pub(super) dmabuf_feedback: Option<ZwpLinuxDmabufFeedbackV1>,
}

impl PrimaryLayers {
    pub(super) fn bind(
        state: &StageWaylandState,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<StageWaylandState>,
        registry: u32,
        wallpaper: bool,
        binding: Option<RailBinding>,
    ) -> Result<Self, String> {
        let bg = PrimaryLayer::create(
            state,
            compositor,
            qh,
            registry,
            if wallpaper {
                MainRole::Wallpaper
            } else {
                MainRole::Backing
            },
        )?;
        let rail = binding
            .map(|b| PrimaryLayer::create(state, compositor, qh, registry, MainRole::Rail(b)))
            .transpose()?;
        let surface = &rail.as_ref().unwrap_or(&bg).surface;
        // The initial connection waits for feedback before selecting the GPU.
        // Changing an output reuses that same GL context and render node.
        let dmabuf_feedback = state
            .dmabuf
            .as_ref()
            .map(|dmabuf| dmabuf.get_surface_feedback(surface, qh, FeedbackSource::Surface));
        Ok(Self {
            bg,
            rail,
            dmabuf_feedback,
        })
    }

    pub(super) fn finish_feedback(&mut self) {
        if let Some(fb) = self.dmabuf_feedback.take() {
            fb.destroy();
        }
    }

    pub(super) fn retire_roles(&mut self) {
        self.finish_feedback();
        drop(self.rail.take());
        self.bg.retire_role();
    }
}

impl Drop for PrimaryLayers {
    fn drop(&mut self) {
        self.finish_feedback();
    }
}
