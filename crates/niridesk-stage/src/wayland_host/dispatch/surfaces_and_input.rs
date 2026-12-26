//! Wayland `Dispatch` impls for `wl_seat`, `wl_pointer`, `zwlr_layer_surface_v1`,
//! `wp_fractional_scale_v1`, and `wl_callback`.

use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use wayland_client::protocol::{wl_callback, wl_pointer, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use super::state::{
    ScaleTarget, StageWaylandState, SurfaceKind, clamp_fractional_scale_120, clamp_logical_dim,
};
use crate::layout::PointerHitResult;
use crate::rail::{BTN_MIDDLE, BTN_RIGHT};
use crate::wayland_host::BTN_LEFT;

impl Dispatch<wl_seat::WlSeat, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            } else if !caps.contains(wl_seat::Capability::Pointer)
                && let Some(ptr) = state.pointer.take()
            {
                if ptr.version() >= 3 {
                    ptr.release();
                }
                if state.pointer_on_rail {
                    state.pointer_on_rail = false;
                    state.needs_redraw = true;
                }
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                if state
                    .rail_surface_id
                    .as_ref()
                    .is_some_and(|id| *id == surface.id())
                {
                    state.pointer_on_rail = true;
                    state.pointer_enters = state.pointer_enters.saturating_add(1);
                    state.record_pointer_position(surface_x, surface_y);
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Leave { surface, .. } => {
                if state
                    .rail_surface_id
                    .as_ref()
                    .is_some_and(|id| *id == surface.id())
                {
                    state.pointer_on_rail = false;
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if state.pointer_on_rail && state.record_pointer_position(surface_x, surface_y) {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                if state.pointer_on_rail
                    && matches!(btn_state, WEnum::Value(wl_pointer::ButtonState::Pressed))
                {
                    if matches!(button, BTN_LEFT | BTN_RIGHT | BTN_MIDDLE) {
                        state.push_pointer_button(button, state.cursor_x, state.cursor_y);
                    }
                    if button == BTN_LEFT
                        && let Some(layout) = state.layout.as_ref()
                    {
                        match layout.hit_test(state.cursor_x, state.cursor_y) {
                            PointerHitResult::Pill(_) => {
                                state.pill_clicks = state.pill_clicks.saturating_add(1);
                                state.needs_redraw = true;
                            }
                            PointerHitResult::TransparentGap => {
                                state.gap_clicks = state.gap_clicks.saturating_add(1);
                            }
                            PointerHitResult::ShadowPad => {
                                state.shadow_pad_clicks = state.shadow_pad_clicks.saturating_add(1);
                            }
                            PointerHitResult::Outside => {}
                        }
                    }
                }
            }
            wl_pointer::Event::Axis { axis, value, .. }
                if state.pointer_on_rail
                    && matches!(axis, WEnum::Value(wl_pointer::Axis::VerticalScroll)) =>
            {
                state.push_pointer_scroll(value, state.cursor_x, state.cursor_y);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, SurfaceKind> for StageWaylandState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        kind: &SurfaceKind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                match kind {
                    SurfaceKind::Background => {
                        let new_w = if width > 0 {
                            clamp_logical_dim(width)
                        } else {
                            state.bg_logical_w
                        };
                        let new_h = if height > 0 {
                            clamp_logical_dim(height)
                        } else {
                            state.bg_logical_h
                        };
                        if new_w != state.bg_logical_w || new_h != state.bg_logical_h {
                            state.bg_needs_redraw = true;
                        }
                        state.bg_logical_w = new_w;
                        state.bg_logical_h = new_h;
                        state.bg_configured = true;
                    }
                    SurfaceKind::Rail => {
                        if width > 0 {
                            state.rail_logical_w = clamp_logical_dim(width);
                        }
                        if height > 0 {
                            state.rail_logical_h = clamp_logical_dim(height);
                        }
                        state.rail_configured = true;
                    }
                    SurfaceKind::Osd => {
                        if width > 0 {
                            state.osd_logical_w = clamp_logical_dim(width);
                        }
                        if height > 0 {
                            state.osd_logical_h = clamp_logical_dim(height);
                        }
                        state.osd_configured = true;
                    }
                    SurfaceKind::Tooltip => {
                        state.tooltip_configured = true;
                    }
                    SurfaceKind::SecondaryBg(reg) => {
                        if width > 0 && height > 0 {
                            state
                                .secondary_bg_sizes
                                .insert(*reg, (clamp_logical_dim(width), clamp_logical_dim(height)));
                        }
                        state.secondary_bg_configured.insert(*reg, true);
                        state.outputs_changed = true;
                    }
                    SurfaceKind::SecondaryRail(reg) => {
                        if width > 0 && height > 0 {
                            state
                                .secondary_rail_sizes
                                .insert(*reg, (clamp_logical_dim(width), clamp_logical_dim(height)));
                        }
                        state.secondary_rail_configured.insert(*reg, true);
                        state.outputs_changed = true;
                    }
                }
            }
            zwlr_layer_surface_v1::Event::Closed => match kind {
                SurfaceKind::Background => state.bg_closed = true,
                SurfaceKind::Rail => {
                    state.rail_closed = true;
                    state.pointer_on_rail = false;
                }
                SurfaceKind::Osd => state.osd_closed = true,
                SurfaceKind::Tooltip => state.tooltip_closed = true,
                SurfaceKind::SecondaryBg(reg) => {
                    state.secondary_bg_configured.insert(*reg, false);
                    state.secondary_bg_closed.insert(*reg);
                    state.outputs_changed = true;
                }
                SurfaceKind::SecondaryRail(reg) => {
                    state.secondary_rail_configured.insert(*reg, false);
                    state.secondary_rail_closed.insert(*reg);
                    state.outputs_changed = true;
                }
            },
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ScaleTarget> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        target: &ScaleTarget,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
        {
            let scale = clamp_fractional_scale_120(scale);
            match *target {
                ScaleTarget::Primary => {
                    if scale != state.fractional_scale_120 {
                        state.fractional_scale_120 = scale;
                        state.scale_changed = true;
                        state.bg_needs_redraw = true;
                        state.needs_redraw = true;
                    }
                }
                ScaleTarget::Osd => {
                    state.osd_scale_120 = scale;
                }
                ScaleTarget::Tooltip => {
                    state.tooltip_scale_120 = scale;
                }
                ScaleTarget::Secondary(reg) => {
                    if state.output_manager.update_fractional_scale(reg, scale) {
                        state.outputs_changed = true;
                    }
                }
            }
        }
    }
}

impl Dispatch<wl_callback::WlCallback, SurfaceKind> for StageWaylandState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        kind: &SurfaceKind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            match kind {
                SurfaceKind::Background => {
                    if state.in_idle_phase {
                        state.stray_frame_cbs = state.stray_frame_cbs.saturating_add(1);
                    }
                    state.bg_frame_cb_pending = false;
                    state.bg_frame_cb_ready = true;
                }
                SurfaceKind::Rail => {
                    if state.in_idle_phase {
                        state.stray_frame_cbs = state.stray_frame_cbs.saturating_add(1);
                    }
                    state.rail_frame_cb = None;
                    state.rail_frame_cb_pending = false;
                    state.rail_frame_cb_ready = true;
                }
                SurfaceKind::Osd
                | SurfaceKind::Tooltip
                | SurfaceKind::SecondaryBg(_)
                | SurfaceKind::SecondaryRail(_) => {}
            }
        }
    }
}
