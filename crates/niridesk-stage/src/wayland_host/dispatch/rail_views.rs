//! Associate accepted input with one live rail and its last submitted layout.
//! The map is bounded by the primary and capped secondary surfaces. Object IDs
//! include the Wayland generation, so a delayed leave or frame callback cannot
//! target a replacement surface even when a connector stays connected.

use wayland_client::{Proxy, backend::ObjectId, protocol::wl_callback};

use super::state::StageWaylandState;
use crate::rail::RailSceneLayout;

/// A surface can be hidden, closed or replaced before frame.done. That
/// event normally destroys the proxy automatically, but the server can
/// discard the callback together with the surface. Dropping WlCallback's
/// Rust handle alone leaves the client-side proxy and queue data allocated.
/// Keep exactly one owner until completion or retirement of its rail.
pub(in crate::wayland_host) struct PendingFrame(wl_callback::WlCallback);

impl From<wl_callback::WlCallback> for PendingFrame {
    fn from(callback: wl_callback::WlCallback) -> Self {
        Self(callback)
    }
}

impl Drop for PendingFrame {
    fn drop(&mut self) {
        // wl_callback has no destroy request. The backend checks its
        // generation under lock. InvalidId means done was already received.
        if let Some(backend) = self.0.backend().upgrade() {
            let _ = backend.destroy_object(&self.0.id());
        }
    }
}

pub(in crate::wayland_host) struct RailView {
    surface: ObjectId,
    /// None until the first configure. A zero axis delegates sizing to the
    /// client. Replacing a layer also retires its measured size.
    pub(in crate::wayland_host) configured: Option<(i32, i32)>,
    pub(in crate::wayland_host) scene: Option<RailSceneLayout>,
    pub(in crate::wayland_host) frame: Option<PendingFrame>,
    pub(in crate::wayland_host) dirty: bool,
}

impl StageWaylandState {
    pub(in crate::wayland_host) fn bind_rail(&mut self, reg: u32, surface: ObjectId) {
        // Promotion can replace a secondary before its role is retired.
        self.forget_rail_input(reg);
        self.rail_views.insert(
            reg,
            RailView {
                surface,
                configured: None,
                scene: None,
                frame: None,
                dirty: true,
            },
        );
    }

    /// Ack every configure in the protocol handler. Identical sizes should
    /// never cause another render/commit/configure feedback loop.
    pub(super) fn configure_rail(&mut self, reg: u32, width: u32, height: u32) {
        let Some(view) = self.rail_views.get_mut(&reg) else {
            return;
        };
        let size = (
            super::state::clamp_logical_dim(width),
            super::state::clamp_logical_dim(height),
        );
        if view.configured.replace(size) != Some(size) {
            view.dirty = true;
        }
    }

    /// Size hints for the old cross axis would shrink the long axis to the
    /// previous strip thickness. Keep mapped roles configured and use the
    /// output bounds until the compositor supplies the new extent.
    pub(in crate::wayland_host) fn rotate_rails(&mut self) {
        for view in self.rail_views.values_mut() {
            if view.configured.is_some() {
                view.configured = Some((0, 0));
            }
            view.dirty = true;
        }
    }

    pub(in crate::wayland_host) fn unbind_rail(&mut self, reg: u32, surface: &ObjectId) {
        if self
            .rail_views
            .get(&reg)
            .is_some_and(|v| v.surface == *surface)
        {
            self.rail_views.remove(&reg);
            self.forget_rail_input(reg);
        }
    }

    pub(super) fn rail_output(&self, surface: &ObjectId) -> Option<u32> {
        self.rail_views
            .iter()
            .find_map(|(&reg, v)| (v.surface == *surface).then_some(reg))
    }

    pub(in crate::wayland_host) fn rail_scene(
        &self,
        target: Option<u32>,
    ) -> Option<&RailSceneLayout> {
        self.rail_views.get(&target?)?.scene.as_ref()
    }

    pub(in crate::wayland_host) fn forget_rail_input(&mut self, reg: u32) {
        if self.pointer_output == Some(reg) {
            self.leave_rail();
        }
        if self.queued_output == Some(reg) {
            self.clear_pointer_queue();
        }
        if let Some(view) = self.rail_views.get_mut(&reg) {
            view.scene = None;
            view.frame = None;
        }
    }

    pub(super) fn clear_pointer_queue(&mut self) {
        self.queued_output = None;
        self.pending_pointer_buttons.clear();
        self.pending_pointer_scrolls.clear();
    }

    pub(super) fn enter_rail(&mut self, reg: u32, x: f64, y: f64) {
        if !self.record_pointer_position(x, y) || !self.rail_views.contains_key(&reg) {
            self.leave_rail();
            return;
        }
        if self.queued_output != Some(reg) {
            // Coalescing is only valid in one logical coordinate space.
            self.clear_pointer_queue();
        }
        self.pointer_changed |= self.pointer_output != Some(reg);
        self.pointer_output = Some(reg);
        self.pointer_enters = self.pointer_enters.saturating_add(1);
        self.needs_redraw = true;
    }

    pub(super) fn leave_rail(&mut self) {
        if self.pointer_output.take().is_some() {
            self.pointer_changed = true;
            self.needs_redraw = true;
        }
        // A button followed by leave in the same event batch still belongs
        // to its original surface. Unbinding the layer also drops that batch.
    }

    pub(in crate::wayland_host) fn any_frame_pending(&self) -> bool {
        self.rail_views.values().any(|view| view.frame.is_some())
    }

    pub(super) fn finish_frame(&mut self, reg: u32, callback: &wl_callback::WlCallback) {
        let Some(view) = self.rail_views.get_mut(&reg) else {
            return;
        };
        if !view
            .frame
            .as_ref()
            .is_some_and(|armed| armed.0.id() == callback.id())
        {
            return;
        }
        view.frame = None;
        if self.in_idle_phase {
            self.stray_frame_cbs = self.stray_frame_cbs.saturating_add(1);
        }
        if self.bound_output == Some(reg) {
            self.rail_frame_cb_ready = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retiring_and_replacing_a_view_release_only_its_own_frame_proxy() {
        // display.sync creates a real wl_callback on an isolated in-memory
        // peer. Leave every reply pending, as on an output removed mid-frame.
        let (client, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection = wayland_client::Connection::from_socket(client).unwrap();
        let queue = connection.new_event_queue::<StageWaylandState>();
        let request = || {
            connection
                .display()
                .sync(&queue.handle(), super::super::SurfaceKind::Rail)
        };
        let mut state = StageWaylandState::new();
        let first = request();
        let second = request();
        for (reg, callback) in [(1, first.clone()), (2, second.clone())] {
            state.bind_rail(reg, ObjectId::null());
            state.rail_views.get_mut(&reg).unwrap().frame = Some(callback.into());
        }
        assert!(state.any_frame_pending() && first.is_alive() && second.is_alive());
        state.finish_frame(1, &second);
        assert!(first.is_alive());
        state.unbind_rail(1, &ObjectId::null());
        assert!(!first.is_alive() && second.is_alive());
        let next = request();
        state.bind_rail(2, ObjectId::null());
        assert!(!second.is_alive());
        state.rail_views.get_mut(&2).unwrap().frame = Some(next.clone().into());
        state.finish_frame(2, &second);
        assert!(next.is_alive() && state.any_frame_pending());
        // Simulate done destroying the proxy before the Rust event is
        // dispatched. The subsequent drop must be harmless.
        connection.backend().destroy_object(&next.id()).unwrap();
        state.finish_frame(2, &next);
        assert!(!next.is_alive() && !state.any_frame_pending());
    }

    #[test]
    fn configure_is_local_and_rotation_never_configures_an_unmapped_view() {
        let mut state = StageWaylandState::new();
        for reg in [2, 3] {
            state.bind_rail(reg, ObjectId::null());
            state.rail_views.get_mut(&reg).unwrap().dirty = false;
        }
        state.configure_rail(2, 100, 680);
        assert!(state.rail_views[&2].dirty);
        assert!(!state.rail_views[&3].dirty);
        state.rail_views.get_mut(&2).unwrap().dirty = false;
        state.configure_rail(2, 100, 680);
        assert!(!state.rail_views[&2].dirty);
        state.rotate_rails();
        assert_eq!(state.rail_views[&2].configured, Some((0, 0)));
        assert_eq!(state.rail_views[&3].configured, None);
        state.bind_rail(2, ObjectId::null());
        assert_eq!(state.rail_views[&2].configured, None);
    }

    #[test]
    fn changing_output_discards_overlapping_coordinates() {
        let mut state = StageWaylandState::new();
        state.bind_rail(1, ObjectId::null());
        state.bind_rail(2, ObjectId::null());
        state.enter_rail(1, 9.0, 20.0);
        state.push_pointer_button(0x110, 9.0, 20.0);
        state.push_pointer_scroll(5.0, 9.0, 20.0);
        state.leave_rail();
        assert_eq!(state.queued_output, Some(1));
        assert_eq!(state.pending_pointer_buttons.len(), 1);
        state.enter_rail(2, 9.0, 20.0);
        assert_eq!(state.pointer_output, Some(2));
        assert!(state.pending_pointer_buttons.is_empty());
        assert!(state.pending_pointer_scrolls.is_empty());
        assert!(state.rail_scene(state.pointer_output).is_none());
    }

    #[test]
    fn replacement_invalidates_input_even_on_same_connector() {
        let mut state = StageWaylandState::new();
        state.bind_rail(11, ObjectId::null());
        state.enter_rail(11, 1.0, 2.0);
        state.push_pointer_button(0x110, 1.0, 2.0);
        state.bind_rail(11, ObjectId::null());
        assert!(state.pointer_output.is_none() && state.queued_output.is_none());
        assert!(state.pending_pointer_buttons.is_empty());
        state.enter_rail(11, f64::NAN, 2.0);
        assert!(state.pointer_output.is_none());
        state.enter_rail(11, 3.0, 4.0);
        state.unbind_rail(11, &ObjectId::null());
        assert!(state.pointer_output.is_none());
        assert!(state.rail_views.is_empty());
    }
}
