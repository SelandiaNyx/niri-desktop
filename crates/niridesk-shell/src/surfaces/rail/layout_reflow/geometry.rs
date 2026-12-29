//! Geometry inputs and change classification for the four dock edges.
//! A partial layout is valid only while size, edge and gaps are unchanged.
//! GTK mounting, timers and window lifecycle stay with the controller.

use crate::state::ShellModel;
use niridesk_design::CornerProfile;
use niridesk_ipc::{DockEdge, RailStyle};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RailGeometry {
    pub(super) edge: DockEdge,
    pub(super) style: RailStyle,
    pub(super) show_telemetry: bool,
    pub(super) rail_w: i32,
    pub(super) inset: i32,
    pub(super) island_gap: i32,
    pub(super) gap: i32,
}

/// A different island owner needs live reparenting and fresh running-app
/// popovers. Visibility alone needs neither. A pending CSS geometry change
/// (including width or gap) always takes the full path, even on a toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::surfaces::rail) enum IslandUpdate {
    Telemetry,
    Reparent,
}

impl RailGeometry {
    pub(super) fn from_model(model: &ShellModel) -> Self {
        let style = model.snapshot.rail_style;
        let dims = &model.theme.geometry;
        let inset = match style {
            RailStyle::FloatingIslands => i32::from(dims.island_margin_px),
            RailStyle::UnifiedSpine if model.theme.corner_profile == CornerProfile::SoftTactile => {
                8
            }
            RailStyle::UnifiedSpine => 0,
        };
        Self {
            edge: model.snapshot.rail_edge,
            style,
            show_telemetry: model.snapshot.rail_show_telemetry,
            rail_w: i32::from(dims.rail_width_px),
            inset,
            island_gap: i32::from(dims.island_gap_px),
            gap: i32::from(dims.layout_gap_px),
        }
    }

    pub(super) fn island_update(self, old: Self) -> Option<IslandUpdate> {
        if old == self {
            return None;
        }
        if old.style != self.style {
            let adjusted = Self {
                style: self.style,
                inset: self.inset,
                show_telemetry: self.show_telemetry,
                ..old
            };
            return (self == adjusted).then_some(IslandUpdate::Reparent);
        }
        (self
            == Self {
                show_telemetry: self.show_telemetry,
                ..old
            })
        .then_some(IslandUpdate::Telemetry)
    }
}

/// Exact rail widget dimensions derived from `rail_width_px` so vertical orientation never
/// overflows `44`/`48`/`52`px and horizontal rail height stays locked to `rail_w`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RailCellDims {
    pub cell_dim: i32,
    pub pod_btn_dim: i32,
    pub compact_record_dim: i32,
}

impl RailCellDims {
    pub(crate) fn for_rail(rail_w: i32) -> Self {
        let clamped_w = rail_w.clamp(36, 72);
        Self {
            cell_dim: (clamped_w - 10).clamp(30, 42),
            pod_btn_dim: (clamped_w - 14).clamp(26, 38),
            compact_record_dim: (clamped_w - 12).clamp(28, 40),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_island_and_telemetry_changes_can_skip_full_geometry() {
        let initial = RailGeometry {
            edge: DockEdge::Top,
            style: RailStyle::UnifiedSpine,
            show_telemetry: true,
            rail_w: 48,
            inset: 0,
            island_gap: 4,
            gap: 8,
        };
        assert_eq!(initial.island_update(initial), None);
        let hidden = RailGeometry {
            show_telemetry: false,
            ..initial
        };
        assert_eq!(hidden.island_update(initial), Some(IslandUpdate::Telemetry));
        let islands = RailGeometry {
            style: RailStyle::FloatingIslands,
            inset: 8,
            ..hidden
        };
        assert_eq!(islands.island_update(initial), Some(IslandUpdate::Reparent));
        assert_eq!(initial.island_update(islands), Some(IslandUpdate::Reparent));
        for changed in [
            RailGeometry {
                rail_w: 44,
                ..islands
            },
            RailGeometry { gap: 12, ..islands },
            RailGeometry {
                island_gap: 5,
                ..islands
            },
            RailGeometry {
                edge: DockEdge::Right,
                ..islands
            },
            RailGeometry { inset: 8, ..hidden },
        ] {
            assert_eq!(changed.island_update(initial), None);
        }
    }
}
