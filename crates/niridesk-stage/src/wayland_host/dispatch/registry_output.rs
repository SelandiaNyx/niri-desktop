//! Wayland `Dispatch` impls for registry discovery, `wl_output`, background-effect capabilities,
//! presentation feedback, and `zwp_linux_dmabuf_feedback_v1`.

use niridesk_wayland::dmabuf_device::decode_dmabuf_dev_t;
use niridesk_wayland::idle_and_effects::capabilities_support_blur;
use niridesk_wayland::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_presentation::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use niridesk_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use niridesk_wayland::official::zwp_linux_dmabuf_v1::{
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use wayland_client::protocol::{wl_compositor, wl_output, wl_region, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};

use super::state::{FeedbackSource, StageWaylandState};

delegate_noop!(StageWaylandState: ignore wl_compositor::WlCompositor);
delegate_noop!(StageWaylandState: ignore wl_surface::WlSurface);
delegate_noop!(StageWaylandState: ignore wl_region::WlRegion);
delegate_noop!(StageWaylandState: ignore ZwlrLayerShellV1);
delegate_noop!(StageWaylandState: ignore ExtBackgroundEffectSurfaceV1);
delegate_noop!(StageWaylandState: ignore WpFractionalScaleManagerV1);
delegate_noop!(StageWaylandState: ignore WpViewporter);
delegate_noop!(StageWaylandState: ignore WpViewport);
delegate_noop!(StageWaylandState: ignore ZwpLinuxDmabufV1);

impl Dispatch<wl_output::WlOutput, u32> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        registry_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let reg = *registry_name;
        // Ignore protocol events already in flight when the global disappeared.
        if !state.outputs.iter().any(|(id, _)| *id == reg) {
            return;
        }
        match event {
            wl_output::Event::Name { name } => {
                state.output_manager.update_name(reg, name);
                state.outputs_changed = true;
            }
            wl_output::Event::Description { description } => {
                state.output_manager.update_description(reg, description);
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(mode_flags),
                width,
                height,
                refresh,
            } if mode_flags.contains(wl_output::Mode::Current) && width > 0 && height > 0 => {
                state.logical_outputs.modes.insert(reg, (width, height));
                state
                    .output_manager
                    .update_mode(reg, width, height, refresh);
                state.outputs_changed = true;
            }
            wl_output::Event::Scale { factor } => {
                let has_frac = state.fractional_mgr.is_some();
                state
                    .output_manager
                    .update_integer_scale(reg, factor, has_frac);
                let clamped = factor.clamp(1, 4);
                if state.bound_output == Some(reg) && state.integer_output_scale != clamped {
                    state.integer_output_scale = clamped;
                    if !has_frac {
                        let s120 = (clamped as u32) * 120;
                        if state.fractional_scale_120 != s120 {
                            state.fractional_scale_120 = s120;
                            state.scale_changed = true;
                            state.bg_needs_redraw = true;
                        }
                    }
                }
                state.outputs_changed = true;
            }
            wl_output::Event::Done => {
                state.output_manager.mark_done(reg);
                state.outputs_changed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "ext_background_effect_manager_v1" if state.bg_effect_mgr.is_none() => {
                    state.bg_effect_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_mgr.is_none() => {
                    state.fractional_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wp_presentation" if state.presentation.is_none() => {
                    state.presentation = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "zwp_linux_dmabuf_v1" if state.dmabuf.is_none() && version >= 4 => {
                    // Bind <= v5 so `main_device` is emitted cleanly on v4/v5/v6+ compositors.
                    state.dmabuf = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "zxdg_output_manager_v1" if state.logical_outputs.manager.is_none() => {
                    state.logical_outputs.manager =
                        Some((name, registry.bind(name, version.min(3), qh, ())));
                    for (id, output) in &state.outputs {
                        state.logical_outputs.attach(*id, output, qh);
                    }
                }
                "wl_output" => {
                    let out = registry.bind(name, version.min(4), qh, name);
                    state.logical_outputs.attach(name, &out, qh);
                    state.outputs.push((name, out));
                    state.output_manager.register_output(name);
                    state.outputs_changed = true;
                    state.bg_needs_redraw = true;
                    state.needs_redraw = true;
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.logical_outputs.remove(name);
                let Some(index) = state.outputs.iter().position(|(id, _)| *id == name) else {
                    return;
                };
                let (_, handle) = state.outputs.remove(index);
                state.retired_outputs.push(handle);
                state.output_manager.remove_output(name);
                state.secondary_bg_sizes.remove(&name);
                state.secondary_bg_configured.remove(&name);
                state.secondary_bg_closed.remove(&name);
                state.secondary_rail_closed.remove(&name);
                state.outputs_changed = true;
                state.bg_needs_redraw = true;
                state.needs_redraw = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            state.blur_supported = capabilities_support_blur(flags);
        }
    }
}

impl Dispatch<WpPresentation, ()> for StageWaylandState {
    fn event(
        _: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let _ = event;
    }
}

impl Dispatch<WpPresentationFeedback, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented { .. } => {
                state.frames_presented = state.frames_presented.saturating_add(1);
                state.presentation_pending = state.presentation_pending.saturating_sub(1);
            }
            wp_presentation_feedback::Event::Discarded => {
                state.frames_discarded = state.frames_discarded.saturating_add(1);
                state.presentation_pending = state.presentation_pending.saturating_sub(1);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, FeedbackSource> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _src: &FeedbackSource,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                if let Some(dev_t) = decode_dmabuf_dev_t(&device) {
                    state.main_device_dev_t = Some(dev_t);
                }
            }
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, .. } => {
                // Close format-table FD immediately; only `main_device` is needed for EGL gating.
                drop(fd);
            }
            zwp_linux_dmabuf_feedback_v1::Event::Done => {
                state.dmabuf_feedback_done = true;
            }
            _ => {}
        }
    }
}
