//! Geometry-only rail requests. The IPC acknowledgement and any subsequent
//! snapshot must observe the new placement and mapped islands immediately.
//! Never resolve a palette, compile CSS or read preferences on this path.

use super::{ShellCoordinator, ThemeUpdateParams};
use crate::daemon::theme_engine::preferences::Edits;
use crate::state::BackendCommand;
use niridesk_ipc::{DaemonEvent, DockEdge, RailStyle, stage::StageRequest};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    edge: DockEdge,
    style: RailStyle,
    telemetry: bool,
}

impl Placement {
    fn changed(self, request: &ThemeUpdateParams) -> Self {
        Self {
            edge: request.rail_edge.unwrap_or(self.edge),
            style: request.rail_style.unwrap_or(self.style),
            telemetry: request.rail_show_telemetry.unwrap_or(self.telemetry),
        }
    }
}

impl ShellCoordinator {
    pub(super) fn apply_rail_request(&mut self, request: ThemeUpdateParams) {
        self.place_rail(request, true);
    }

    /// The scene worker already saved and checked just this one field.
    /// Do not rebroadcast a palette, apply unknown external theme edits,
    /// or publish a second appearance receipt that displaces scene undo.
    pub(in crate::daemon) fn project_scene_telemetry(&mut self, target: bool) {
        self.place_rail(
            ThemeUpdateParams {
                rail_show_telemetry: Some(target),
                ..Default::default()
            },
            false,
        );
    }

    fn place_rail(&mut self, request: ThemeUpdateParams, persist: bool) {
        if !self.model.ephemeral {
            self.preferences.reload.advance();
        }
        let snapshot = &mut self.model.snapshot;
        let before = Placement {
            edge: snapshot.rail_edge,
            style: snapshot.rail_style,
            telemetry: snapshot.rail_show_telemetry,
        };
        let after = before.changed(&request);
        if before == after {
            // Preserve the existing event contract for an idempotent request.
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: snapshot.active_theme_preset.clone(),
                dark: snapshot.dark_mode,
            });
            return;
        }
        snapshot.rail_edge = after.edge;
        snapshot.rail_style = after.style;
        snapshot.rail_show_telemetry = after.telemetry;
        let appearance = &mut self.model.user_state.appearance;
        appearance.rail_edge = after.edge;
        appearance.rail_style = after.style;
        appearance.rail_show_telemetry = after.telemetry;
        self.rail.apply_rail_placement(&self.model);
        if before.edge != after.edge || before.style != after.style {
            self.sync_drawer_anchors(true);
        }
        self.sync_compositor_blur_all();
        if crate::wayland_bridge::window_uses_gl_renderer(&self.rail.window) {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }
        if !self.model.ephemeral {
            if persist {
                let mut edits = Edits::appearance();
                edits.set("rail_edge", before.edge, after.edge);
                edits.set("rail_style", before.style, after.style);
                edits.set("rail_show_telemetry", before.telemetry, after.telemetry);
                self.persist_preferences(edits);
            }
            if before.edge != after.edge {
                self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                    StageRequest::SetRailEdge {
                        edge: after.edge.as_slug().to_owned(),
                    },
                )));
            }
            self.sync_stage_rail_if_changed();
        }
        self.sync_snapshot_surfaces();
        let _ = self.event_tx.send(DaemonEvent::StateUpdated(Box::new(
            self.model.snapshot.clone(),
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_dispatch_excludes_full_reload_and_mixed_requests() {
        let mut request = ThemeUpdateParams::default();
        assert!(request.is_explicit_empty_reload() && !request.is_rail_only());
        request.rail_style = Some(RailStyle::UnifiedSpine);
        assert!(request.is_rail_only() && !request.is_explicit_empty_reload());
        let old = Placement {
            edge: DockEdge::Top,
            style: RailStyle::FloatingIslands,
            telemetry: true,
        };
        let next = old.changed(&request);
        assert_eq!(
            next,
            Placement {
                style: RailStyle::UnifiedSpine,
                ..old
            }
        );
        request.rail_show_telemetry = Some(false);
        request.rail_edge = Some(DockEdge::Right);
        assert!(request.is_rail_only());
        assert_eq!(
            next.changed(&request),
            Placement {
                edge: DockEdge::Right,
                telemetry: false,
                ..next
            }
        );
        request.dynamic_palette = Some(false);
        assert!(!request.is_rail_only());
        request.dynamic_palette = None;
        request.clear_opacity_override = true;
        assert!(!request.is_rail_only());
    }
}
