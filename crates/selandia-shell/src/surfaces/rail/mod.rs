//! Surface 1: `Nyx Rail` (`namespace = "selandia-rail"`, `Layer::Top`, `auto_exclusive_zone_enable`).
//!
//! Architectural 4-way edge spine (`Left` / `Right` / `Top` / `Bottom`) aligned to the `1.25×`
//! physical grid, decomposed into six cohesive submodules:
//! - [`workspaces`]: Brand/Omni-Ray sigil trigger, Niri Workspaces & 2D column pips strip,
//!   and tactile discrete scroll stepping (`UiEvent::StepWorkspace`).
//! - [`running_apps`]: Live grouped Running Applications Bar (`.nyx-app-dock-btn`) & window popover.
//! - [`telemetry`]: 4-cell live Telemetry Pod (`CPU` / `GPU` / `MEM` / `NET`) with click-to-toggle
//!   alt modes and right-click Studio deep-jump.
//! - [`sni_tray_ui`]: Native StatusNotifierItem (SNI) System Tray Pod & `com.canonical.dbusmenu` UI.
//! - [`status_pills`]: Tabular clock, pulsing recording pill, activity capsule, Quick Controls Pod
//!   (including clamped discrete volume scroll `[0..=100]` / `[0..=150]`), wireless battery pill,
//!   notification bell/badge, and System Actions Pod.
//! - [`layout_reflow`]: 4-way `DockEdge` Layer-Shell anchoring, `RailCellDims` sizing, and
//!   orientation reflow controller.
//!
//! This facade preserves 100% public API parity on [`NyxRailSurface`] so `daemon/*` and
//! `surfaces/mod.rs` compile without modification.

mod layout_reflow;
mod running_apps;
mod sni_tray_ui;
mod status_pills;
mod telemetry;
mod workspaces;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use selandia_design::tr;
use selandia_ipc::{DockEdge, UiLocale};
use selandia_sys::TrayMenuNode;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(test)]
pub(crate) use layout_reflow::RailCellDims;

use layout_reflow::{LayoutReflowController, RailCellDims as CellDims, RailReflowTargets};
use running_apps::RunningAppsSection;
use sni_tray_ui::TraySection;
use status_pills::{CenterZoneSection, ControlsAndActionsSection};
use telemetry::TelemetryPod;
use workspaces::WorkspacesSection;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::init_layer_window;

/// Apply both visual hover tooltip and screen-reader accessible label to a rail control widget.
pub(super) fn set_accessible_tooltip(widget: &impl IsA<gtk4::Widget>, tip: &str) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Dismiss and unparent any active `Nyx Rail` popover before presenting a replacement.
pub(super) fn retire_existing_popover(slot: &Rc<RefCell<Option<gtk4::Popover>>>) {
    if let Some(old) = slot.borrow_mut().take() {
        old.popdown();
        old.unparent();
    }
}

/// Parent `popover` onto `anchor_widget`, temporarily raise Layer-Shell `KeyboardMode::OnDemand`
/// while open, and restore `KeyboardMode::None` on dismissal so normal clicks never steal focus.
pub(super) fn present_rail_popover(
    popover: &gtk4::Popover,
    anchor_widget: &impl IsA<gtk4::Widget>,
    rail_window: &gtk4::ApplicationWindow,
    slot: &Rc<RefCell<Option<gtk4::Popover>>>,
) {
    popover.set_parent(anchor_widget);
    let slot_cleanup = Rc::clone(slot);
    let win_cleanup = rail_window.clone();
    popover.connect_closed(move |pop| {
        let matches_self = slot_cleanup
            .borrow()
            .as_ref()
            .is_some_and(|cur| cur == pop);
        if matches_self {
            let _ = slot_cleanup.borrow_mut().take();
            if gtk4_layer_shell::is_supported()
                && win_cleanup.keyboard_mode() != KeyboardMode::None
            {
                win_cleanup.set_keyboard_mode(KeyboardMode::None);
            }
        }
        pop.unparent();
    });
    *slot.borrow_mut() = Some(popover.clone());
    if gtk4_layer_shell::is_supported() && rail_window.keyboard_mode() != KeyboardMode::OnDemand {
        rail_window.set_keyboard_mode(KeyboardMode::OnDemand);
    }
    popover.popup();
}

pub struct NyxRailSurface {
    pub window: gtk4::ApplicationWindow,
    root_center: gtk4::CenterBox,
    workspaces: WorkspacesSection,
    running_apps: RunningAppsSection,
    center: CenterZoneSection,
    telemetry: TelemetryPod,
    tray: TraySection,
    controls: ControlsAndActionsSection,
    layout: LayoutReflowController,
    active_popover: Rc<RefCell<Option<gtk4::Popover>>>,
    locale: Rc<Cell<UiLocale>>,
}

impl NyxRailSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let edge = model.snapshot.rail_edge;
        let rail_w_px = i32::from(model.theme.geometry.rail_width_px);

        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "Selandia Nyx 边栏", "Selandia Nyx Rail")));
        init_layer_window(&window, "selandia-rail", Layer::Top, KeyboardMode::None);
        if gtk4_layer_shell::is_supported() {
            window.auto_exclusive_zone_enable();
        }

        let current_edge = Rc::new(Cell::new(edge));
        let current_rail_w = Rc::new(Cell::new(rail_w_px));
        let locale = Rc::new(Cell::new(loc));
        let active_popover: Rc<RefCell<Option<gtk4::Popover>>> = Rc::new(RefCell::new(None));

        let zone_gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let item_gap = (zone_gap / 2).max(2);
        let init_dims = CellDims::for_rail(rail_w_px);

        let root_center = gtk4::CenterBox::new();
        root_center.set_orientation(gtk4::Orientation::Vertical);
        root_center.add_css_class("nyx-rail");

        let start_box = gtk4::Box::new(gtk4::Orientation::Vertical, zone_gap);
        start_box.set_halign(gtk4::Align::Center);
        start_box.set_valign(gtk4::Align::Center);

        let center_box = gtk4::Box::new(gtk4::Orientation::Vertical, zone_gap);
        center_box.set_halign(gtk4::Align::Center);
        center_box.set_valign(gtk4::Align::Center);

        let end_box = gtk4::Box::new(gtk4::Orientation::Vertical, zone_gap);
        end_box.set_halign(gtk4::Align::Center);
        end_box.set_valign(gtk4::Align::Center);

        // 1. Start Zone: Brand/Omni-Ray Trigger + Workspaces + Running Apps Bar
        let workspaces = workspaces::build(&ui_tx, init_dims, item_gap);
        start_box.append(&workspaces.brand_btn);
        start_box.append(&workspaces.start_divider);
        start_box.append(&workspaces.workspaces_box);

        let running_apps = running_apps::build(item_gap, &ui_tx);
        start_box.append(&running_apps.running_apps_box);

        // 2. Center Zone: Stacked/Single-Line Clock + Record Pill + Activity Capsule
        let center = status_pills::build_center_zone(model, &ui_tx);
        center_box.append(&center.clock_btn);
        center_box.append(&center.record_pill_btn);
        center_box.append(&center.activity_capsule);

        // 3. End Zone: 4-Pod Architecture (Telemetry -> Tray -> Quick Controls -> Actions)
        let telemetry = telemetry::build(model.telemetry.clone(), &current_edge, &locale, &ui_tx);
        end_box.append(&telemetry.container);

        let tray = sni_tray_ui::build(&ui_tx);
        end_box.append(&tray.tray_box);

        let controls = status_pills::build_controls_and_actions(model, &ui_tx);
        end_box.append(&controls.controls_pod);
        end_box.append(&controls.actions_pod);

        root_center.set_start_widget(Some(&start_box));
        root_center.set_center_widget(Some(&center_box));
        root_center.set_end_widget(Some(&end_box));
        window.set_child(Some(&root_center));

        let reflow_targets = RailReflowTargets {
            window: window.clone(),
            root_center: root_center.clone(),
            start_box,
            brand_btn: workspaces.brand_btn.clone(),
            workspaces_box: workspaces.workspaces_box.clone(),
            running_apps_box: running_apps.running_apps_box.clone(),
            center_box,
            clock_btn: center.clock_btn.clone(),
            clock_box: center.clock_box.clone(),
            clock_hh_label: center.clock_hh_label.clone(),
            clock_mm_label: center.clock_mm_label.clone(),
            clock_day_label: center.clock_day_label.clone(),
            clock_inline_label: center.clock_inline_label.clone(),
            record_pill_btn: center.record_pill_btn.clone(),
            recording_state: Rc::clone(&center.recording_state),
            locale: Rc::clone(&locale),
            activity_capsule: center.activity_capsule.clone(),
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
                controls.power_btn.clone(),
            ],
            notif_btn: controls.notif_btn.clone(),
            notif_box: controls.notif_box.clone(),
            wireless_batt_btn: controls.wireless_batt_btn.clone(),
            wireless_batt_box: controls.wireless_batt_box.clone(),
            wireless_batt_icon: controls.wireless_batt_icon.clone(),
            end_box,
        };
        let layout = LayoutReflowController::new(current_edge, current_rail_w, reflow_targets);

        let mut surface = Self {
            window,
            root_center,
            workspaces,
            running_apps,
            center,
            telemetry,
            tray,
            controls,
            layout,
            active_popover,
            locale,
        };

        surface.apply_geometry_and_edge(model, false);
        surface.refresh_clock();
        surface.sync_from_model(model);
        surface
    }

    /// Re-apply `DockEdge` orientation, `auto_exclusive_zone_enable()`, sub-widget orientation flip,
    /// and unmap/remap when `DockEdge` changes so Niri immediately re-allocates `3072×44` vs `48×1728`.
    pub fn apply_geometry_and_edge(&mut self, model: &ShellModel, debounce: bool) {
        let outcome = self.layout.apply(model, debounce);
        if outcome.applied_immediately {
            self.refresh_clock();
            self.refresh_monitor_cells();
            if outcome.rebuild_strips {
                self.rebuild_workspaces(model);
                self.rebuild_running_apps(model);
                self.rebuild_tray(model);
            }
        }
    }

    pub fn root_orientation(&self) -> gtk4::Orientation {
        self.root_center.orientation()
    }

    pub fn is_inline_clock_visible(&self) -> bool {
        self.center.is_inline_clock_visible()
    }

    pub fn has_edge_class(&self, edge: DockEdge) -> bool {
        self.root_center.has_css_class(edge.css_class())
    }

    /// Refresh tabular clock (`16\n12\n周二` vertical vs `16:12 · 周二` horizontal).
    pub fn refresh_clock(&self) {
        self.center.refresh_clock(
            self.locale.get(),
            self.layout.current_edge.get().is_horizontal(),
        );
    }

    /// Fast `O(1)` update of the notification unread counter & DND icon during high-rate D-Bus bursts.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        self.controls.sync_notification_badge(unread, dnd_enabled);
    }

    /// Lightweight `O(1)` alias to refresh only the notification unread badge & DND icon.
    pub fn sync_notification_badge_only(&self, model: &ShellModel) {
        self.sync_notification_badge(
            model.snapshot.unread_notifications,
            model.snapshot.dnd_enabled,
        );
    }

    /// Lightweight incremental sync for SNI tray updates without rebuilding workspaces, apps, or telemetry.
    pub fn sync_tray_only(&self, model: &ShellModel) {
        self.rebuild_tray(model);
    }

    /// Synchronize workspaces, running apps dock, SNI tray, recording pill, and localized tooltips from `model`.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "Selandia Nyx 边栏", "Selandia Nyx Rail")));

        self.workspaces.sync_brand_tooltip(loc);
        self.refresh_clock();
        self.rebuild_workspaces(model);
        self.rebuild_running_apps(model);
        self.rebuild_tray(model);
        self.sync_recording_pill(model);
        self.controls.sync_from_model(model, loc);
        self.center.sync_activity_capsule(model, loc);
        self.sync_telemetry(model);
    }

    /// Update the glanceable `Nyx Rail` wireless peripheral battery pill from `model`.
    pub fn sync_wireless_batteries(&self, model: &ShellModel) {
        self.controls.sync_wireless_batteries(model);
    }

    /// Fast `O(1)` update of the 4 live telemetry monitor cells (CPU / GPU / MEM / NET).
    pub fn sync_telemetry(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.telemetry.sync(
            model.telemetry.as_ref(),
            self.layout.current_edge.get().is_horizontal(),
            loc,
        );
    }

    fn refresh_monitor_cells(&self) {
        self.telemetry.refresh(
            self.layout.current_edge.get().is_horizontal(),
            self.locale.get(),
        );
    }

    pub fn sync_recording_pill(&self, model: &ShellModel) {
        self.locale.set(model.locale());
        self.center.sync_recording_pill(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
        );
    }

    fn rebuild_workspaces(&self, model: &ShellModel) {
        self.workspaces.rebuild(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
        );
    }

    fn rebuild_running_apps(&self, model: &ShellModel) {
        self.running_apps.rebuild(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
            &self.window,
            &self.active_popover,
        );
    }

    fn rebuild_tray(&self, model: &ShellModel) {
        self.tray.rebuild(
            model,
            self.layout.current_rail_w.get(),
            &self.active_popover,
        );
    }

    /// Open a styled GTK4 `Popover` menu for a fetched `com.canonical.dbusmenu` tree.
    pub fn present_tray_menu(
        &self,
        registered_id: &str,
        menu_path: &str,
        root: &TrayMenuNode,
        locale: UiLocale,
    ) {
        self.tray.present_menu(
            registered_id,
            menu_path,
            root,
            locale,
            &self.window,
            &self.active_popover,
        );
    }
}
