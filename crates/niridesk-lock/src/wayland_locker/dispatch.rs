//! Wayland protocol `Dispatch` implementations for `LockerState`.

use std::os::fd::AsFd;
use std::time::Instant;

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use niridesk_wayland::official::ext_session_lock_v1::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use niridesk_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use niridesk_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport,
    wp_viewporter::WpViewporter,
};

use super::shm_surface::LINUX_BTN_LEFT;
use super::state::{LockerState, MAX_LOCK_OUTPUTS};
use crate::state_loader::ClockSnapshot;

/// Returns `true` when pre-lock `candidate` is neither already bound nor queued and total tracked
/// outputs (`outputs + pending_outputs`) stay strictly below [`MAX_LOCK_OUTPUTS`].
fn should_queue_pending_output(
    already_bound: bool,
    existing_count: usize,
    pending_names: impl IntoIterator<Item = u32>,
    candidate: u32,
) -> bool {
    if already_bound {
        return false;
    }
    let mut pending_len = 0usize;
    for name in pending_names {
        if name == candidate {
            return false;
        }
        pending_len = pending_len.saturating_add(1);
    }
    existing_count.saturating_add(pending_len) < MAX_LOCK_OUTPUTS
}

impl Dispatch<wl_registry::WlRegistry, ()> for LockerState {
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
                "ext_session_lock_manager_v1" if state.lock_manager.is_none() => {
                    state.lock_manager = Some(registry.bind::<ExtSessionLockManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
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
                "wl_output" => {
                    // Handles BOTH startup outputs AND monitors hotplugged while session is locked!
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    if state.session_lock.is_some() {
                        state.bind_lock_surface_for_output(name, output, qh);
                    } else if should_queue_pending_output(
                        state.outputs.contains_key(&name),
                        state.outputs.len(),
                        state.pending_outputs.iter().map(|(n, _)| *n),
                        name,
                    ) {
                        state.pending_outputs.push((name, output));
                    } else if wayland_client::Proxy::version(&output) >= 3 {
                        output.release();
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

delegate_noop!(LockerState: wl_compositor::WlCompositor);
delegate_noop!(LockerState: ignore wl_shm::WlShm);
delegate_noop!(LockerState: wl_shm_pool::WlShmPool);
delegate_noop!(LockerState: ignore wl_surface::WlSurface);
delegate_noop!(LockerState: ExtSessionLockManagerV1);
delegate_noop!(LockerState: WpFractionalScaleManagerV1);
delegate_noop!(LockerState: WpViewporter);
delegate_noop!(LockerState: WpViewport);

impl Dispatch<wl_output::WlOutput, u32> for LockerState {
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

impl Dispatch<wl_buffer::WlBuffer, (u32, usize)> for LockerState {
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

impl Dispatch<WpFractionalScaleV1, u32> for LockerState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.preferred_scale_120 = Some(scale);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockerState {
    fn event(
        state: &mut Self,
        _proxy: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => {
                state.is_locked = true;
            }
            ext_session_lock_v1::Event::Finished => {
                state.lock_finished = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, u32> for LockerState {
    fn event(
        state: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            lock_surface.ack_configure(serial);
            if let Some(out) = state.outputs.get_mut(output_name) {
                out.logical_width = width.max(1);
                out.logical_height = height.max(1);
                out.configured = true;
            }
            // Per `ext-session-lock-v1`: attach and commit non-null buffer immediately after first `ack_configure`!
            if let Some(shm) = state.shm.clone() {
                let clock = ClockSnapshot::now_for_locale(state.locale);
                let auth_vis = state.current_auth_visual_state(Instant::now());
                state.render_single_output(*output_name, &shm, qh, &clock, &auth_vis);
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for LockerState {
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
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }

            let has_ptr = caps.contains(wl_seat::Capability::Pointer);
            if has_ptr && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            } else if !has_ptr {
                state.pointer_output = None;
                if state.hovered_media_btn.take().is_some() {
                    state.needs_redraw = true;
                }
                if let Some(ptr) = state.pointer.take()
                    && wayland_client::Proxy::version(&ptr) >= 3
                {
                    ptr.release();
                }
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for LockerState {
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
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                let target_out = state
                    .outputs
                    .iter()
                    .find(|(_, out)| out.wl_surface == surface)
                    .map(|(&name, _)| name);
                state.pointer_output = target_out;
                state.pointer_logical_pos = (surface_x, surface_y);
                state.update_pointer_hover();
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_output = None;
                if state.hovered_media_btn.take().is_some() {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_logical_pos = (surface_x, surface_y);
                state.update_pointer_hover();
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } if button == LINUX_BTN_LEFT => {
                if let Some(action) = state.hit_test_pointer_media_button() {
                    state.dispatch_media_action(action);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for LockerState {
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
            } => {
                match key_state {
                    wl_keyboard::KeyState::Released => state.handle_key_event(key, false),
                    wl_keyboard::KeyState::Pressed => state.handle_key_event(key, true),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_LOCK_OUTPUTS, should_queue_pending_output};

    #[test]
    fn should_queue_pending_output_dedups_and_enforces_max_cap() {
        assert!(should_queue_pending_output(false, 0, [10, 20], 30));
        // Duplicate in `outputs` or `pending_outputs` is rejected.
        assert!(!should_queue_pending_output(true, 1, [10, 20], 30));
        assert!(!should_queue_pending_output(false, 0, [10, 20], 10));
        // Combined count strictly bounded below `MAX_LOCK_OUTPUTS` (32).
        assert_eq!(MAX_LOCK_OUTPUTS, 32);
        assert!(should_queue_pending_output(false, MAX_LOCK_OUTPUTS - 2, [10], 20));
        assert!(!should_queue_pending_output(false, MAX_LOCK_OUTPUTS - 1, [10], 20));
        assert!(!should_queue_pending_output(false, MAX_LOCK_OUTPUTS, [], 99));
    }
}

