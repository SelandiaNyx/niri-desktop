//! Rail and renderer changes share the visual editor's ordered lane.
//! These controls select only their own keys, never a general theme reload.
//! The renderer preference takes effect on a later Shell start.
use crate::runtime::{ActiveThemeConfig, StudioRuntime};
use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference};

impl StudioRuntime {
    pub fn persist_and_broadcast_dock_edge(&self, cfg: &ActiveThemeConfig) {
        self.edit_appearance(|next| next.rail_edge = cfg.rail_edge);
    }

    pub fn persist_and_broadcast_rail_style(&self, cfg: &ActiveThemeConfig) {
        self.edit_appearance(|next| {
            next.rail_style = cfg.rail_style;
            next.rail_show_telemetry = cfg.rail_show_telemetry;
        });
    }

    pub fn persist_stage_policy_and_reload(
        &self,
        residence: StageUiResidencePolicy,
        renderer: UiGtkRendererPreference,
    ) {
        self.edit_appearance(|next| {
            next.stage_ui_residence = residence.as_str().to_owned();
            next.ui_gtk_renderer = renderer.as_str().to_owned();
        });
    }
}
