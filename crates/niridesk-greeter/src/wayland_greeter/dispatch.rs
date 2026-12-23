//! Wayland protocol `Dispatch` implementations for `GreeterState`.

use std::os::fd::AsFd;
use std::time::Instant;

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use niridesk_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use niridesk_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport,
    wp_viewporter::WpViewporter,
};
use niridesk_wayland::wlr::zwlr_layer_shell_v1::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

use super::shm_surface::{BTN_LEFT, ShellSurfaceRole};
use super::state::GreeterState;
use niridesk_lock::state_loader::ClockSnapshot;

impl Dispatch<wl_registry::WlRegistry, ()> for GreeterState {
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
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat_global_name = Some(name);
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(8), qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    state.layer_shell = Some(registry.bind::<ZwlrLayerShellV1, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "xdg_wm_base" if state.xdg_wm_base.is_none() => {
                    state.xdg_wm_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(5), qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_manager.is_none() => {
                    state.fractional_manager =
                        Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter =
                        Some(registry.bind::<WpViewporter, _, _>(name, version.min(1), qh, ()));
                }
                "wp_cursor_shape_manager_v1" if state.cursor_shape_mgr.is_none() => {
                    let mgr = registry.bind::<WpCursorShapeManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    if let Some(ptr) = &state.pointer
                        && state.cursor_shape_dev.is_none()
                    {
                        state.cursor_shape_dev = Some(mgr.get_pointer(ptr, qh, ()));
                    }
                    state.cursor_shape_mgr = Some(mgr);
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    if state.layer_shell.is_some() && state.startup_bound {
                        state.bind_layer_surface_for_output(name, output, qh);
                    } else {
                        state.pending_outputs.push((name, output));
                    }
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.handle_global_remove(name);
            }
            _ => {}
        }
    }
}

delegate_noop!(GreeterState: wl_compositor::WlCompositor);
delegate_noop!(GreeterState: ignore wl_shm::WlShm);
delegate_noop!(GreeterState: wl_shm_pool::WlShmPool);
delegate_noop!(GreeterState: ignore wl_surface::WlSurface);
delegate_noop!(GreeterState: ZwlrLayerShellV1);
delegate_noop!(GreeterState: WpFractionalScaleManagerV1);
delegate_noop!(GreeterState: WpViewporter);
delegate_noop!(GreeterState: WpViewport);
delegate_noop!(GreeterState: WpCursorShapeManagerV1);
delegate_noop!(GreeterState: WpCursorShapeDeviceV1);

impl Dispatch<wl_output::WlOutput, u32> for GreeterState {
    fn event(
        state: &mut Self,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.buffer_scale_int = factor.max(1);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, (u32, usize)> for GreeterState {
    fn event(
        state: &mut Self,
        _buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        &(output_name, slot_idx): &(u32, usize),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event
            && let Some(out) = state.outputs.get_mut(&output_name)
        {
            if let Some(slot) = out.slots.get_mut(slot_idx).and_then(Option::as_mut) {
                slot.busy = false;
            }
            if out.deferred_redraw {
                out.deferred_redraw = false;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u32> for GreeterState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.preferred_scale_120 = Some(scale);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for GreeterState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer_surface.ack_configure(serial);
                if let Some(out) = state.outputs.get_mut(output_name) {
                    if width > 0 {
                        out.logical_width = width;
                    }
                    if height > 0 {
                        out.logical_height = height;
                    }
                    out.configured = true;
                }
                if let Some(shm) = state.shm.clone() {
                    let clock = ClockSnapshot::now_for_locale(state.locale);
                    state.render_single_output(*output_name, &shm, qh, &clock, Instant::now());
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(mut out) = state.outputs.remove(output_name) {
                    out.destroy_proxies();
                }
                if state.outputs.is_empty() {
                    state.closed_by_compositor = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for GreeterState {
    fn event(
        _state: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, u32> for GreeterState {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if let Some(out) = state.outputs.get_mut(output_name) {
                if let ShellSurfaceRole::Xdg {
                    pending_width,
                    pending_height,
                    ..
                } = out.role
                {
                    out.logical_width = pending_width.max(1);
                    out.logical_height = pending_height.max(1);
                }
                out.configured = true;
            }
            if let Some(shm) = state.shm.clone() {
                let clock = ClockSnapshot::now_for_locale(state.locale);
                state.render_single_output(*output_name, &shm, qh, &clock, Instant::now());
            }
        }
    }
}

impl Dispatch<XdgToplevel, u32> for GreeterState {
    fn event(
        state: &mut Self,
        _toplevel: &XdgToplevel,
        event: xdg_toplevel::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if let Some(out) = state.outputs.get_mut(output_name)
                    && let ShellSurfaceRole::Xdg {
                        pending_width,
                        pending_height,
                        ..
                    } = &mut out.role
                {
                    if width > 0 {
                        *pending_width = width as u32;
                    }
                    if height > 0 {
                        *pending_height = height as u32;
                    }
                }
            }
            xdg_toplevel::Event::Close => {
                state.closed_by_compositor = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for GreeterState {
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
            let has_kbd = caps.contains(wl_seat::Capability::Keyboard);
            if has_kbd && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            } else if !has_kbd
                && let Some(kbd) = state.keyboard.take()
                && Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }

            let has_ptr = caps.contains(wl_seat::Capability::Pointer);
            if has_ptr && state.pointer.is_none() {
                let ptr = seat.get_pointer(qh, ());
                if let Some(mgr) = &state.cursor_shape_mgr {
                    state.cursor_shape_dev = Some(mgr.get_pointer(&ptr, qh, ()));
                }
                state.pointer = Some(ptr);
            } else if !has_ptr {
                if let Some(dev) = state.cursor_shape_dev.take() {
                    dev.destroy();
                }
                if let Some(ptr) = state.pointer.take()
                    && Proxy::version(&ptr) >= 3
                {
                    ptr.release();
                }
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for GreeterState {
    fn event(
        state: &mut Self,
        _kbd: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                let _ = state.xkb.load_keymap_from_fd(fd.as_fd(), size);
                let caps = state.xkb.is_caps_lock_active();
                let next_layout = state.xkb.active_layout_short_name();
                if caps != state.caps_lock_active || next_layout != state.active_layout_short {
                    state.caps_lock_active = caps;
                    state.active_layout_short = next_layout;
                    state.needs_redraw = true;
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                state
                    .xkb
                    .update_modifiers(mods_depressed, mods_latched, mods_locked, group);
                let caps = state.xkb.is_caps_lock_active();
                let next_layout = state.xkb.active_layout_short_name();
                if caps != state.caps_lock_active || next_layout != state.active_layout_short {
                    state.caps_lock_active = caps;
                    state.active_layout_short = next_layout;
                    state.needs_redraw = true;
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat_rate_hz = rate.clamp(0, 100);
                state.repeat_delay_ms = delay.clamp(100, 2000);
            }
            wl_keyboard::Event::Leave { .. } => {
                state.held_backspace_key = None;
                state.held_backspace_since = None;
                state.last_backspace_repeat = None;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => match key_state {
                wl_keyboard::KeyState::Released => state.handle_key_event(key, false),
                wl_keyboard::KeyState::Pressed => state.handle_key_event(key, true),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for GreeterState {
    fn event(
        state: &mut Self,
        _ptr: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                let target_id = surface.id();
                state.pointer_output = state
                    .outputs
                    .iter()
                    .find(|(_, out)| out.wl_surface.id() == target_id)
                    .map(|(&name, _)| name);
                state.pointer_enter_serial = serial;
                state.pointer_logical_pos = (surface_x, surface_y);
                state.last_cursor_shape = None;
                state.update_pointer_hover();
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_logical_pos = (surface_x, surface_y);
                state.update_pointer_hover();
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_output = None;
                state.last_cursor_shape = None;
                if state.hovered.take().is_some() {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(btn_state),
                ..
            } if button == BTN_LEFT && btn_state == wl_pointer::ButtonState::Released => {
                state.handle_pointer_click();
            }
            _ => {}
        }
    }
}
