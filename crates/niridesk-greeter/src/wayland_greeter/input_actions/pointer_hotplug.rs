//! Pointer hit-testing, cursor-shape synchronization, click dispatch, and Wayland global-remove
//! cleanup for `GreeterState`.
//!
//! - **Owns**: `update_pointer_hover`, `handle_pointer_click`, and `handle_global_remove`.
//! - **Does NOT own**: Raw `wl_pointer` / `wl_registry` protocol callbacks (`dispatch`) or auth
//!   state transitions (`auth_flow`).
//! - **Safety & isolation**: Zero-GTK; checks Wayland proxy version `>= 3` before issuing
//!   `release()` requests on seat capabilities so older compositors never trigger protocol errors,
//!   and resets held backspace state on seat removal to prevent stuck auto-repeat.

use wayland_client::Proxy;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use super::super::state::GreeterState;
use crate::power::PowerAction;
use crate::renderer::{GreeterFocus, HoveredTarget};

impl GreeterState {
    pub(in crate::wayland_greeter) fn update_pointer_hover(&mut self) {
        let next_hover = self.pointer_output.and_then(|out_id| {
            let out = self.outputs.get(&out_id)?;
            let (px, py) = out.logical_to_physical(
                self.pointer_logical_pos.0,
                self.pointer_logical_pos.1,
            );
            out.last_hit_map.hit_test(px, py)
        });

        if next_hover != self.hovered {
            self.hovered = next_hover;
            self.needs_redraw = true;
        }

        let desired_shape = match self.hovered {
            Some(
                HoveredTarget::UserPill
                | HoveredTarget::SessionPill
                | HoveredTarget::SubmitButton
                | HoveredTarget::RebootPill
                | HoveredTarget::PowerOffPill,
            ) => Shape::Pointer,
            Some(HoveredTarget::InputCapsule) => Shape::Text,
            None => Shape::Default,
        };
        if self.last_cursor_shape != Some(desired_shape)
            && let Some(dev) = &self.cursor_shape_dev
            && self.pointer_enter_serial != 0
        {
            dev.set_shape(self.pointer_enter_serial, desired_shape);
            self.last_cursor_shape = Some(desired_shape);
        }
    }

    pub(in crate::wayland_greeter) fn handle_pointer_click(&mut self) {
        self.update_pointer_hover();
        let Some(target) = self.hovered else {
            return;
        };
        match target {
            HoveredTarget::UserPill => self.cycle_user(1),
            HoveredTarget::SessionPill => self.cycle_session(),
            HoveredTarget::InputCapsule => {
                self.pending_power_confirm = None;
                self.focus = GreeterFocus::Password;
                self.needs_redraw = true;
            }
            HoveredTarget::SubmitButton => {
                self.pending_power_confirm = None;
                self.submit_credentials();
            }
            HoveredTarget::RebootPill => self.arm_or_execute_power(PowerAction::Reboot),
            HoveredTarget::PowerOffPill => self.arm_or_execute_power(PowerAction::PowerOff),
        }
    }

    pub(in crate::wayland_greeter) fn handle_global_remove(&mut self, name: u32) {
        self.pending_outputs.retain(|(n, _)| *n != name);
        if let Some(mut removed) = self.outputs.remove(&name) {
            removed.destroy_proxies();
        }
        if self.pointer_output == Some(name) {
            self.pointer_output = None;
            self.hovered = None;
        }
        if self.seat_global_name == Some(name) {
            self.seat_global_name = None;
            self.seat = None;
            self.held_backspace_key = None;
            self.held_backspace_since = None;
            self.last_backspace_repeat = None;
            if let Some(dev) = self.cursor_shape_dev.take() {
                dev.destroy();
            }
            if let Some(ptr) = self.pointer.take()
                && Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
            if let Some(kbd) = self.keyboard.take()
                && Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
        }
    }
}
