//! Surface 1: `Spatial Rail` (`namespace = "niridesk-rail"`, `Layer::Top`, `RailStyle::FloatingIslands`
//! default / `RailStyle::UnifiedSpine` classic).
//!
//! Spatial Glass v2 multi-island 4-way edge rail (`Left` / `Right` / `Top` / `Bottom`) aligned to
//! arbitrary fractional DPI scales (`1.0×`..`2.0×`), decomposed into cohesive submodules:
//! - [`islands`]: 5-island compositor-native Layer-Shell host and `FloatingIslands <-> UnifiedSpine` reparenting.
//! - [`workspaces`], [`running_apps`], [`telemetry`], [`sni_tray_ui`], [`status_pills`]: rail section builders.
//! - [`layout_reflow`]: 4-way `DockEdge` & `RailStyle` reflow coordinator.
//! - [`popover_host`]: shared popover slot, `KeyboardMode` restoration, and accessible tooltips.
//! - [`island_lifecycle`]: window queries, stage suspension, audits, and tray/cast menu dispatch.
//! - [`sync_ops`]: geometry reflow, incremental model sync, and section strip rebuilds.
//!
//! Preserves 100% public API parity on [`SpatialRailSurface`] so `daemon/*` and `surfaces/mod.rs`
//! integrate cleanly while unlocking true multi-island wallpaper visibility.

pub(crate) mod bundled_icons;
mod capsule_tooltip;
mod cast_menu;
mod island_lifecycle;
mod islands;
mod layout_reflow;
mod popover_host;
mod running_apps;
mod sni_tray_ui;
mod status_pills;
mod sync_ops;
mod telemetry;
pub(crate) mod tooltip_pill;
mod transient_menu;
mod tray_requests;
mod workspaces;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_ipc::UiLocale;
use niridesk_sys::RailClockFormat;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(test)]
pub(crate) use layout_reflow::RailCellDims;
pub(super) use popover_host::{
    ActiveRailPopoverSlot, present_rail_popover, retire_existing_popover, set_accessible_tooltip,
};
pub(crate) use sni_tray_ui::{
    is_safe_absolute_icon_file, is_safe_icon_lookup_name, should_register_icon_theme_path,
};

use cast_menu::CastMenuHost;
use islands::RailIslandHost;
use layout_reflow::{LayoutReflowController, RailCellDims as CellDims, RailReflowTargets};
use running_apps::RunningAppsSection;
use sni_tray_ui::TraySection;
use status_pills::{CenterZoneSection, ControlsAndActionsSection};
use telemetry::TelemetryPod;
use workspaces::WorkspacesSection;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::quick_deck::focus_timer::{RailBadgeCallback, subscribe_rail_badge};

pub struct SpatialRailSurface {
    /// Primary navigation island window (`namespace = "niridesk-rail"`).
    pub window: gtk4::ApplicationWindow,
    host: RailIslandHost,
    workspaces: WorkspacesSection,
    running_apps: RunningAppsSection,
    center: CenterZoneSection,
    telemetry: TelemetryPod,
    tray: TraySection,
    tray_requests: tray_requests::TrayRequests,
    controls: ControlsAndActionsSection,
    layout: LayoutReflowController,
    active_popover: ActiveRailPopoverSlot,
    cast_menu: CastMenuHost,
    locale: Rc<Cell<UiLocale>>,
    clock_format: Rc<Cell<RailClockFormat>>,
    show_lunar_in_clock: Rc<Cell<bool>>,
    _focus_timer_sub: RailBadgeCallback,
}

impl SpatialRailSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let edge = model.snapshot.rail_edge;
        let style = model.snapshot.rail_style;
        let rail_w_px = i32::from(model.theme.geometry.rail_width_px);
        let zone_gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let item_gap = (zone_gap / 2).max(2);
        let inset = i32::from(model.theme.geometry.island_margin_px);
        let island_gap = i32::from(model.theme.geometry.island_gap_px);
        let init_dims = CellDims::for_rail(rail_w_px);

        let host = RailIslandHost::new(app, loc, edge, style, zone_gap, inset, island_gap);
        host.rail_visible.set(model.snapshot.rail_visible);
        let window = host.nav_window.clone();

        let current_edge = Rc::new(Cell::new(edge));
        let current_rail_w = Rc::new(Cell::new(rail_w_px));
        let locale = Rc::new(Cell::new(loc));
        let clock_format = Rc::new(Cell::new(model.rail_layout.clock_format));
        let show_lunar_in_clock = Rc::new(Cell::new(model.rail_layout.show_lunar_in_clock));
        let active_popover: ActiveRailPopoverSlot = Rc::new(RefCell::new(None));

        // 1. Navigation & Running Apps Sections
        let workspaces = workspaces::build(&ui_tx, init_dims, item_gap);
        let running_apps = running_apps::build(item_gap, &ui_tx);
        // 2. Center Dynamic Island: Editorial Clock + Record Pill + Activity Capsule
        let center = status_pills::build_center_zone(model, &ui_tx);
        // 3. Telemetry + SNI Tray + Quick Controls + System Actions
        let telemetry = telemetry::build(model.telemetry.clone(), &current_edge, &locale, &ui_tx);
        let tray = sni_tray_ui::build(&ui_tx);
        let controls = status_pills::build_controls_and_actions(model, &ui_tx);

        let reflow_targets = RailReflowTargets {
            host: host.clone(),
            brand_btn: workspaces.brand_btn.clone(),
            start_divider: workspaces.start_divider.clone(),
            workspaces_box: workspaces.workspaces_box.clone(),
            running_apps_box: running_apps.running_apps_box.clone(),
            clock_btn: center.clock_btn.clone(),
            clock_box: center.clock_box.clone(),
            clock_hh_label: center.clock_hh_label.clone(),
            clock_mm_label: center.clock_mm_label.clone(),
            clock_day_label: center.clock_day_label.clone(),
            clock_inline_label: center.clock_inline_label.clone(),
            record_pill_btn: center.record_pill_btn.clone(),
            cast_pill_btn: center.cast_pill_btn.clone(),
            recording_state: Rc::clone(&center.recording_state),
            locale: Rc::clone(&locale),
            activity_capsule: center.activity_capsule.clone(),
            custom_capsules_box: center.custom_capsules_box.clone(),
            mpris_btn: center.mpris_btn.clone(),
            telemetry_pod: telemetry.container.clone(),
            monitor_cells: telemetry.cells.clone(),
            tray_box: tray.tray_box.clone(),
            controls_pod: controls.controls_pod.clone(),
            actions_pod: controls.actions_pod.clone(),
            pod_buttons: [
                controls.vol_btn.clone(),
                controls.net_btn.clone(),
                controls.bt_btn.clone(),
                controls.perf_btn.clone(),
                controls.ai_btn.clone(),
                controls.deck_btn.clone(),
            ],
            notif_btn: controls.notif_btn.clone(),
            notif_box: controls.notif_box.clone(),
            wireless_batt_btn: controls.wireless_batt_btn.clone(),
            wireless_batt_box: controls.wireless_batt_box.clone(),
            wireless_batt_icon: controls.wireless_batt_icon.clone(),
        };
        let layout = LayoutReflowController::new(
            current_edge.clone(),
            current_rail_w.clone(),
            reflow_targets,
        );
        let focus_timer_sub = subscribe_rail_badge(center.make_focus_timer_listener(
            host.clone(),
            current_edge,
            current_rail_w,
            Rc::clone(&locale),
        ));

        let mut surface = Self {
            window,
            host,
            workspaces,
            running_apps,
            center,
            telemetry,
            tray,
            tray_requests: tray_requests::TrayRequests::default(),
            controls,
            layout,
            active_popover,
            cast_menu: CastMenuHost::new(&ui_tx),
            locale,
            clock_format,
            show_lunar_in_clock,
            _focus_timer_sub: focus_timer_sub,
        };

        bundled_icons::prewarm_bundled_icons();
        surface.apply_geometry_and_edge(model, false);
        surface.refresh_clock();
        surface.sync_from_model(model);
        surface
    }
}
