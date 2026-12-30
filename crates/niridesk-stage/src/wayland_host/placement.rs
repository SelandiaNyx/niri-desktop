//! Handle live output changes once per Wayland event batch. A layer-shell
//! surface cannot move to another wl_output. Promote a new explicitly bound
//! pair without closing the IPC server, resetting the wallpaper or probing a
//! new GPU. Only the new layer's own configure may start buffer submission.

use niridesk_protocol::stage::{StageEvent, StageRailAction, StageRole};
use wayland_client::Proxy;

use super::RAIL_SHADOW_PAD_PX;
use super::daemon_init::DaemonRuntime;
use super::primary::{MainRole, PrimaryLayer, PrimaryLayers, RailBinding};
use crate::rail::{rail_cross_thickness_px, rail_edge_margin_px};

impl DaemonRuntime {
    pub(super) fn handle_outputs_changed(&mut self) -> Result<(), String> {
        if !std::mem::take(&mut self.session.state.outputs_changed) {
            return Ok(());
        }
        // Reconciliation may retire every rail, including the last window
        // that was current. Keep the parked background current first. If
        // EGL has lost the context, unwind via the normal runtime guard.
        self.egl.make_current(&self.bg_surface)?;

        // The compositor can close a layer before the registry removal, or
        // remove the output before closing the layers. Both orders converge.
        let state = &mut self.session.state;
        if let Some(id) = state.bound_output
            && (state.bg_closed || state.rail_closed)
        {
            state.output_manager.layer_closed(id);
        }
        for &id in state
            .secondary_bg_closed
            .iter()
            .chain(&state.secondary_rail_closed)
        {
            state.output_manager.layer_closed(id);
        }
        let width = rail_cross_thickness_px(&self.theme, self.active_edge);
        let margin = rail_edge_margin_px(&self.theme);
        let binding = (self.role == StageRole::Full && self.rail_ctrl.rail_visible()).then_some(
            RailBinding {
                edge: self.active_edge,
                rail_width_px: width,
                margin_px: margin,
                shadow_pad_px: RAIL_SHADOW_PAD_PX,
                exclusive_zone_override: None,
            },
        );
        // Each failure excludes one connector until a fresh description or
        // replug. Never spin if all outputs are disconnected or refused.
        loop {
            let target = self.session.state.output_manager.anchor();
            if target == self.session.state.bound_output {
                break;
            }
            let Some(id) = target else {
                self.park_layers();
                break;
            };
            match self.rebind(id, binding) {
                Ok(()) => break,
                Err(error) => {
                    tracing::warn!(id, %error, "unable to bind output layers");
                    self.session.state.output_manager.layer_closed(id);
                }
            }
        }

        if let Some(id) = self.session.state.bound_output
            && let Err(error) = self.reconcile_visible_layers(id, binding)
        {
            tracing::warn!(id, %error, "unable to update layer visibility");
        }
        let _ = self.multi_output.reconcile(
            &mut self.session.state,
            &self.session.compositor,
            &self.session.qh,
            &self.egl,
            self.active_edge,
            binding.is_some(),
            self.wallpaper_visible,
            width,
            margin,
        );
        self.outputs_dirty = true;
        if self.role == StageRole::Full {
            self.rail_ctrl.mark_dirty();
            self.rail_dirty = true;
        }
        Ok(())
    }

    fn clear_surface_input(&mut self) {
        if self.rail_ctrl.input.hovered.is_some() {
            self.ipc_server.broadcast_event(&StageEvent::RailAction {
                action: StageRailAction::HoverTargetChanged {
                    target: None,
                    anchor_x: 0,
                    anchor_y: 0,
                },
            });
        }
        self.rail_ctrl.reset_view();
    }

    fn park_layers(&mut self) {
        self.clear_surface_input();
        self.session.state.activate_primary(None, None);
        drop(self.rail_surface.take());
        self.session.primary.retire_roles();
    }

    /// Release hidden roles fully. A null buffer alone can leave a layer
    /// listed by the compositor. Showing a role must not destroy or recreate
    /// an unrelated visible role, or reuse an old configure or frame callback.
    fn reconcile_visible_layers(
        &mut self,
        id: u32,
        binding: Option<RailBinding>,
    ) -> Result<(), String> {
        if self.wallpaper_visible != self.session.primary.bg.layer.is_some() {
            self.session.primary.finish_feedback();
            self.session.state.bg_configured = false;
            if self.wallpaper_visible {
                let new_bg = PrimaryLayer::create(
                    &self.session.state,
                    &self.session.compositor,
                    &self.session.qh,
                    id,
                    MainRole::Wallpaper,
                )?;
                // SAFETY: new_bg belongs to this connection. Its EGL window is
                // dropped first on error and installed before the old proxy retires.
                let window = unsafe {
                    self.egl
                        .create_window_surface(new_bg.surface.id().as_ptr().cast(), 1, 1)?
                };
                self.egl.make_current(&window)?;
                self.bg_surface = window;
                self.session.primary.bg = new_bg;
                self.bg_dirty = true;
            } else {
                self.session.primary.bg.retire_role();
            }
        }
        if binding.is_some() == self.session.primary.rail.is_some() {
            return Ok(());
        }
        self.session.primary.finish_feedback();
        self.clear_surface_input();
        let state = &mut self.session.state;
        state.rail_frame_cb_ready = false;
        state.layout = None;
        if let Some(binding) = binding {
            let rail = PrimaryLayer::create(
                state,
                &self.session.compositor,
                &self.session.qh,
                id,
                MainRole::Rail(binding),
            )?;
            // SAFETY: this wl_surface is kept until the EGL window retires,
            // including if a subsequent configure never arrives.
            let window = unsafe {
                self.egl
                    .create_window_surface(rail.surface.id().as_ptr().cast(), 1, 1)?
            };
            state.bind_rail(id, rail.surface.id());
            self.rail_surface = Some(window);
            self.session.primary.rail = Some(rail);
        } else if let Some(rail) = self.session.primary.rail.take() {
            state.unbind_rail(id, &rail.surface.id());
            drop(self.rail_surface.take());
            drop(rail);
        }
        Ok(())
    }

    fn rebind(&mut self, id: u32, binding: Option<RailBinding>) -> Result<(), String> {
        let primary = PrimaryLayers::bind(
            &self.session.state,
            &self.session.compositor,
            &self.session.qh,
            id,
            self.wallpaper_visible,
            binding,
        )?;
        // New windows stay unpainted until configure. Allocate the smallest
        // native window here: a mode reports physical pixels and cannot tell
        // us the logical buffer size on a rotated or fractional output.
        // SAFETY: Both proxies are on this context's Wayland connection. Local
        // windows drop before primary on error. On success the runtime owns
        // the pair until after its EGL windows have been dropped.
        let bg = unsafe {
            self.egl
                .create_window_surface(primary.bg.surface.id().as_ptr().cast(), 1, 1)?
        };
        let rail = if let Some(rail) = &primary.rail {
            // SAFETY: Same lifetime and connection as the background above.
            Some(unsafe {
                self.egl
                    .create_window_surface(rail.surface.id().as_ptr().cast(), 1, 1)?
            })
        } else {
            None
        };
        self.egl.make_current(&bg)?;
        self.clear_surface_input();
        self.session
            .state
            .activate_primary(Some(id), primary.rail.as_ref().map(|r| r.surface.id()));
        // Assignment order matters: destroy each native window before its
        // wl_surface and keep the new pair alive throughout the transition.
        self.rail_surface = rail;
        self.bg_surface = bg;
        self.session.primary = primary;
        self.bg_dirty = self.wallpaper_visible;
        Ok(())
    }
}
