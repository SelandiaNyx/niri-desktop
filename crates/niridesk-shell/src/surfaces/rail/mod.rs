//! Surface 1: `Spatial Rail` (`namespace = "niridesk-rail"`, `Layer::Top`, `RailStyle::FloatingIslands`
//! default / `RailStyle::UnifiedSpine` classic).
//!
//! Spatial Glass v2 multi-island 4-way edge rail (`Left` / `Right` / `Top` / `Bottom`) aligned to
//! arbitrary fractional DPI scales (`1.0×`..`2.0×`), decomposed into seven cohesive submodules:
//! - [`islands`]: 5-island compositor-native Layer-Shell host (`niridesk-rail`, `-apps`, `-center`,
//!   `-telemetry`, `-end`), single-surface exclusive-zone ownership, reactive sibling offset sync,
//!   monitor-aware app-dock overflow budgeting, and live `FloatingIslands <-> UnifiedSpine` reparenting.
//! - [`workspaces`]: Brand/Omni-Ray sigil trigger, fluid morphing Niri Workspaces & 2D column pips
//!   strip (compact micro-dots for empty spaces), and `110ms` gated discrete scroll stepping.
//! - [`running_apps`]: Elastic live Running Applications Dock (`.nd-app-dock-btn`, 0px when idle).
//! - [`telemetry`]: 4-cell Instrument Strip Telemetry Pod (`CPU`/`GPU`/`MEM`/`NET`) with symbolic
//!   SVG glyphs, right-aligned tabular stacks, axis-aware Cairo level gauges, and Studio deep-jump.
//! - [`sni_tray_ui`]: Native StatusNotifierItem (SNI) System Tray & `com.canonical.dbusmenu` UI.
//! - [`status_pills`]: Editorial tabular clock, pulsing recording pill, Dynamic Island activity
//!   capsule, Quick Controls (with clamped discrete volume scroll), wireless battery pill,
//!   notification bell/badge, and System Actions.
//! - [`layout_reflow`]: 4-way `DockEdge` & `RailStyle` reflow coordinator.
//!
//! Preserves 100% public API parity on [`SpatialRailSurface`] so `daemon/*` and `surfaces/mod.rs`
//! integrate cleanly while unlocking true multi-island wallpaper visibility.

pub(crate) mod bundled_icons;
mod cast_menu;
mod islands;
mod layout_reflow;
mod running_apps;
mod sni_tray_ui;
mod status_pills;
mod telemetry;
pub(crate) mod tooltip_pill;
mod workspaces;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::{RailClockFormat, SniItemStatus, TrayMenuNode};
use tokio::sync::mpsc::UnboundedSender;

#[cfg(test)]
pub(crate) use layout_reflow::RailCellDims;

use cast_menu::CastMenuHost;
use islands::RailIslandHost;
use layout_reflow::{LayoutReflowController, RailCellDims as CellDims, RailReflowTargets};
use running_apps::RunningAppsSection;
use sni_tray_ui::TraySection;
pub(crate) use sni_tray_ui::{
    is_safe_absolute_icon_file, is_safe_icon_lookup_name, should_register_icon_theme_path,
};
use status_pills::{CenterZoneSection, ControlsAndActionsSection};
use telemetry::TelemetryPod;
use workspaces::WorkspacesSection;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::quick_deck::focus_timer::{RailBadgeCallback, subscribe_rail_badge};
use crate::surfaces::{collect_widget_copy_strings, count_real_widgets};

/// Apply both visual hover tooltip and screen-reader accessible label to a rail control widget.
pub(super) fn set_accessible_tooltip(widget: &impl IsA<gtk4::Widget>, tip: &str) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Shared active popover slot storing both the live `Popover` and the owning island window so
/// retiring a popover across islands never leaks `KeyboardMode::OnDemand` on the previous island.
pub(super) type ActiveRailPopoverSlot =
    Rc<RefCell<Option<(gtk4::Popover, gtk4::ApplicationWindow)>>>;

/// Dismiss and unparent any active `Spatial Rail` popover before presenting a replacement, always
/// restoring `KeyboardMode::None` on the previous owning island window.
pub(super) fn retire_existing_popover(slot: &ActiveRailPopoverSlot) {
    if let Some((old, old_win)) = slot.borrow_mut().take() {
        if gtk4_layer_shell::is_supported() && old_win.keyboard_mode() != KeyboardMode::None {
            old_win.set_keyboard_mode(KeyboardMode::None);
        }
        old.popdown();
        // Defer `unparent()` out of synchronous hide/crossing dispatch to prevent GTK4
        // `GDK_IS_SURFACE` assertions on closing layer-shell popovers (GTK issue #5844).
        glib::idle_add_local_once(move || {
            if old.parent().is_some() && !old.is_visible() {
                old.unparent();
            }
        });
    }
}

/// Parent `popover` onto `anchor_widget`, temporarily raise Layer-Shell `KeyboardMode::OnDemand`
/// while open, and restore `KeyboardMode::None` on dismissal so normal clicks never steal focus.
pub(super) fn present_rail_popover(
    popover: &gtk4::Popover,
    anchor_widget: &impl IsA<gtk4::Widget>,
    rail_window: &gtk4::ApplicationWindow,
    slot: &ActiveRailPopoverSlot,
) {
    popover.set_parent(anchor_widget);
    let slot_cleanup = Rc::clone(slot);
    let win_cleanup = rail_window.clone();
    popover.connect_closed(move |pop| {
        let matches_self = slot_cleanup
            .borrow()
            .as_ref()
            .is_some_and(|(cur, _)| cur == pop);
        if matches_self {
            let _ = slot_cleanup.borrow_mut().take();
            if gtk4_layer_shell::is_supported() && win_cleanup.keyboard_mode() != KeyboardMode::None
            {
                win_cleanup.set_keyboard_mode(KeyboardMode::None);
            }
        }
        let pop_unparent = pop.clone();
        glib::idle_add_local_once(move || {
            if pop_unparent.parent().is_some() && !pop_unparent.is_visible() {
                pop_unparent.unparent();
            }
        });
    });
    *slot.borrow_mut() = Some((popover.clone(), rail_window.clone()));
    if gtk4_layer_shell::is_supported() && rail_window.keyboard_mode() != KeyboardMode::OnDemand {
        rail_window.set_keyboard_mode(KeyboardMode::OnDemand);
    }
    popover.popup();
}

pub struct SpatialRailSurface {
    /// Primary navigation island window (`namespace = "niridesk-rail"`).
    pub window: gtk4::ApplicationWindow,
    host: RailIslandHost,
    workspaces: WorkspacesSection,
    running_apps: RunningAppsSection,
    center: CenterZoneSection,
    telemetry: TelemetryPod,
    tray: TraySection,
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

    /// Borrow all 5 island windows (`nav`, `apps`, `center`, `telemetry`, `end`).
    pub fn all_windows(&self) -> [&gtk4::ApplicationWindow; 5] {
        self.host.all_windows()
    }

    /// Borrow all 5 island windows paired with their Layer-Shell namespace keys.
    pub fn keyed_windows(&self) -> [(&'static str, &gtk4::ApplicationWindow); 5] {
        [
            ("niridesk-rail", &self.host.nav_window),
            ("niridesk-rail-apps", &self.host.apps_window),
            ("niridesk-rail-center", &self.host.center_window),
            ("niridesk-rail-telemetry", &self.host.telemetry_window),
            ("niridesk-rail-end", &self.host.end_window),
        ]
    }

    /// Whether the named island window should be mapped while the rail itself is visible.
    pub fn island_should_be_visible(&self, key: &str) -> bool {
        if self.host.stage_suspended.get() {
            return false;
        }
        match self.host.active_style.get() {
            RailStyle::UnifiedSpine => key == "niridesk-rail",
            RailStyle::FloatingIslands => match key {
                "niridesk-rail" | "niridesk-rail-center" | "niridesk-rail-end" => true,
                "niridesk-rail-apps" => self.host.has_running_apps.get(),
                "niridesk-rail-telemetry" => self.host.has_telemetry_or_tray.get(),
                _ => false,
            },
        }
    }

    /// Suspend or restore all 5 GTK4 Rail island windows when `niridesk-stage --role full`
    /// takes ownership of (or releases) the optical Spatial Rail.
    pub fn set_stage_suspended(&self, suspended: bool) {
        if suspended {
            self.retire_active_popover();
        } else {
            self.tray.dismiss_standalone_menu();
        }
        self.cast_menu.dismiss();
        self.host.set_stage_suspended(suspended);
    }

    /// Return `true` while GTK4's Spatial Rail islands are suspended for `niridesk-stage --role full`.
    pub fn is_stage_suspended(&self) -> bool {
        self.host.stage_suspended.get()
    }

    /// Active rail layout style (`FloatingIslands` vs `UnifiedSpine`).
    pub fn rail_style(&self) -> RailStyle {
        self.host.active_style.get()
    }

    /// Rebind all rail island windows onto `target` monitor during display hotplug.
    pub fn sync_monitor(&self, target: Option<&gdk4::Monitor>) {
        self.host.sync_monitor(target);
    }

    /// Update the internal visibility flag without directly mutating window visibility
    /// (used by `BarToggle` so `ShellCoordinator` can run frame-clock-safe deferred unmap).
    pub fn set_rail_visible_flag(&self, visible: bool) {
        self.host.rail_visible.set(visible);
    }

    /// Dismiss any open SNI tray or running-apps popover and restore `KeyboardMode::None`
    /// on its owning island window (called before `BarToggle` hides islands).
    pub fn retire_active_popover(&self) {
        retire_existing_popover(&self.active_popover);
        self.tray.dismiss_standalone_menu();
    }

    /// Recompute dynamic sibling margins (`apps_window` / `telemetry_window`) after mapping.
    pub fn sync_dynamic_offsets(&self) {
        self.host.sync_dynamic_offsets();
    }

    /// Set overall rail visibility (`BarToggle` / startup), cleanly mapping or hiding all islands.
    pub fn set_rail_visible(&self, visible: bool) {
        self.host.rail_visible.set(visible);
        self.host.sync_visibility();
    }

    /// Queue a redraw across all visible rail island windows.
    pub fn queue_draw_all(&self) {
        for win in self.host.all_windows() {
            if win.is_visible() {
                win.queue_draw();
            }
        }
    }

    /// Count active GTK4 widgets across the primary navigation surface and all sibling islands.
    pub fn widget_count(&self) -> u32 {
        if self.host.stage_suspended.get() {
            return 0;
        }
        match self.host.active_style.get() {
            RailStyle::FloatingIslands => self
                .host
                .all_windows()
                .iter()
                .map(|w| count_real_widgets(*w))
                .fold(0u32, u32::saturating_add),
            RailStyle::UnifiedSpine => count_real_widgets(&self.window),
        }
    }

    /// Collect every user-facing copy string across all active rail islands for locale audits.
    pub fn collect_copy_strings(&self) -> Vec<(String, String)> {
        match self.host.active_style.get() {
            RailStyle::FloatingIslands => {
                let mut out = Vec::new();
                for win in self.host.all_windows() {
                    out.extend(collect_widget_copy_strings(win));
                }
                out
            }
            RailStyle::UnifiedSpine => collect_widget_copy_strings(&self.window),
        }
    }

    /// Re-apply `DockEdge` / `RailStyle` orientation, Layer-Shell anchoring, exclusive-zone setup,
    /// and unmap/remap when layout geometry changes so Niri immediately re-allocates bounds.
    ///
    /// Returns `true` when item strips (`workspaces`, `running_apps`, `tray`) were already rebuilt
    /// during this call so callers can follow up with [`Self::sync_non_strip_from_model`] instead
    /// of tearing down and rebuilding all three strips a second time in the same turn.
    pub fn apply_geometry_and_edge(&mut self, model: &ShellModel, debounce: bool) -> bool {
        self.host.rail_visible.set(model.snapshot.rail_visible);
        let outcome = self.layout.apply(model, debounce);
        if outcome.applied_immediately {
            self.refresh_clock();
            self.refresh_monitor_cells();
            if outcome.rebuild_strips {
                self.rebuild_workspaces(model);
                self.rebuild_running_apps(model);
                self.rebuild_tray(model);
            }
            self.sync_telemetry_island_state(model);
            self.center.sync_focus_timer_from_cache(
                self.layout.current_edge.get().is_horizontal(),
                self.layout.current_rail_w.get(),
                self.locale.get(),
            );
            self.host.sync_dynamic_offsets();
        }
        outcome.applied_immediately && outcome.rebuild_strips
    }

    pub fn root_orientation(&self) -> gtk4::Orientation {
        match self.host.active_style.get() {
            RailStyle::FloatingIslands => self.host.nav_island.orientation(),
            RailStyle::UnifiedSpine => self.host.root_center.orientation(),
        }
    }

    pub fn is_inline_clock_visible(&self) -> bool {
        self.center.is_inline_clock_visible()
    }

    pub fn has_edge_class(&self, edge: DockEdge) -> bool {
        self.host.root_center.has_css_class(edge.css_class())
            && self.host.nav_island.has_css_class(edge.css_class())
    }

    /// Refresh tabular clock using the user's configured format and lunar display toggle.
    pub fn refresh_clock(&self) {
        self.center.refresh_clock(
            self.locale.get(),
            self.layout.current_edge.get().is_horizontal(),
            self.clock_format.get(),
            self.show_lunar_in_clock.get(),
        );
    }

    /// Update only the evaluated zero-script declarative status capsules without rebuilding strips.
    pub fn sync_custom_capsules(&self, model: &ShellModel) {
        self.center
            .sync_custom_capsules(model, self.layout.current_edge.get().is_horizontal());
        self.host.sync_dynamic_offsets();
    }

    /// Fast `O(1)` update of the notification unread counter, DND icon, and DND capsule indicator during high-rate D-Bus bursts.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        self.controls.sync_notification_badge(unread, dnd_enabled);
        self.center
            .sync_dnd_indicator(dnd_enabled, self.locale.get());
        self.host.sync_dynamic_offsets();
    }

    /// Lightweight `O(1)` alias to refresh only the notification unread badge & DND icon.
    pub fn sync_notification_badge_only(&self, model: &ShellModel) {
        self.sync_notification_badge(
            model.snapshot.unread_notifications,
            model.snapshot.dnd_enabled,
        );
    }

    /// Lightweight zero-rebuild theme palette sync for pure color/CSS hot-swaps.
    ///
    /// Updates Cairo telemetry ring colors and queues a repaint without tearing down or rebuilding
    /// workspace buttons, running-app groups, SNI tray entries, or control pods.
    pub fn sync_theme_only(&self, model: &ShellModel) {
        let r = &model.theme.roles;
        self.telemetry.sync_palette(
            r.accent,
            r.warning,
            r.error,
            r.ink,
            r.ink_secondary,
            model.theme.mode.is_dark(),
        );
        self.workspaces.sync_brand_graphic(
            !self.layout.current_edge.get().is_horizontal(),
            model.theme.mode.is_dark(),
        );
        self.controls.sync_bundled_icons(model);
        self.queue_draw_all();
    }

    /// Lightweight incremental sync for SNI tray updates without rebuilding workspaces, apps, or telemetry.
    pub fn sync_tray_only(&self, model: &ShellModel) {
        self.rebuild_tray(model);
        self.sync_telemetry_island_state(model);
    }

    /// Synchronize rail locale, titles, telemetry palette, clock, recording pill, controls,
    /// activity capsule, and dynamic offsets WITHOUT rebuilding workspace/app/tray widget strips.
    ///
    /// Used immediately after [`Self::apply_geometry_and_edge`] returns `true` (strips already
    /// rebuilt) so `SetDockEdge` and `SetRailStyle` never perform redundant double strip rebuilds.
    pub fn sync_non_strip_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.clock_format.set(model.rail_layout.clock_format);
        self.show_lunar_in_clock
            .set(model.rail_layout.show_lunar_in_clock);
        self.host.set_titles(loc);
        self.host.rail_visible.set(model.snapshot.rail_visible);
        self.workspaces
            .workspaces_box
            .set_visible(model.rail_layout.show_workspaces);
        self.workspaces
            .start_divider
            .set_visible(model.rail_layout.show_workspaces);

        let r = &model.theme.roles;
        self.telemetry.sync_palette(
            r.accent,
            r.warning,
            r.error,
            r.ink,
            r.ink_secondary,
            model.theme.mode.is_dark(),
        );

        self.workspaces.sync_brand_tooltip(loc);
        self.workspaces.sync_brand_graphic(
            !self.layout.current_edge.get().is_horizontal(),
            model.theme.mode.is_dark(),
        );
        self.refresh_clock();
        self.sync_recording_pill(model);
        self.center.sync_cast_pill(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
        );
        self.controls.sync_from_model(model, loc);
        self.center.sync_activity_capsule(
            model,
            loc,
            self.layout.current_edge.get().is_horizontal(),
        );
        self.center.sync_focus_timer_from_cache(
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
            loc,
        );
        self.center
            .sync_custom_capsules(model, self.layout.current_edge.get().is_horizontal());
        self.sync_telemetry(model);
        self.sync_telemetry_island_state(model);
        self.host.sync_dynamic_offsets();
    }

    /// Synchronize workspaces, running apps dock, SNI tray, recording pill, and localized tooltips from `model`.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.rebuild_workspaces(model);
        self.rebuild_running_apps(model);
        self.rebuild_tray(model);
        self.sync_non_strip_from_model(model);
    }

    /// Update the glanceable `Spatial Rail` wireless peripheral battery pill from `model`.
    pub fn sync_wireless_batteries(&self, model: &ShellModel) {
        self.controls.sync_wireless_batteries(model);
        self.host.sync_dynamic_offsets();
    }

    /// Fast `O(1)` update of the 4 live telemetry monitor cells (CPU / GPU / MEM / NET).
    pub fn sync_telemetry(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        let net_connected = model.network_status.as_ref().is_none_or(|st| st.connected);
        self.telemetry.sync(
            model.telemetry.as_ref(),
            net_connected,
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

    fn sync_telemetry_island_state(&self, model: &ShellModel) {
        let show_tele = model.snapshot.rail_show_telemetry;
        let has_tray = model.rail_layout.show_tray
            && model
                .tray_items
                .iter()
                .any(|item| item.status != SniItemStatus::Passive);
        self.telemetry.container.set_visible(show_tele);
        self.tray.tray_box.set_visible(has_tray);
        self.host
            .telemetry_tray_divider
            .set_visible(show_tele && has_tray);
        self.host.has_telemetry_or_tray.set(show_tele || has_tray);
        self.host.sync_visibility();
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
        self.host.sync_dynamic_offsets();
    }

    fn rebuild_running_apps(&self, model: &ShellModel) {
        if !model.rail_layout.show_running_apps {
            self.running_apps.running_apps_box.set_visible(false);
            self.host.has_running_apps.set(false);
            self.host.sync_visibility();
            return;
        }
        self.running_apps.running_apps_box.set_visible(true);
        let horizontal = self.layout.current_edge.get().is_horizontal();
        let rail_w = self.layout.current_rail_w.get();
        let max_groups = self.host.max_visible_app_groups(horizontal, rail_w);
        let has_apps = self.running_apps.rebuild(
            model,
            horizontal,
            rail_w,
            max_groups,
            self.host.apps_popover_window(),
            &self.active_popover,
        );
        self.host.has_running_apps.set(has_apps);
        self.host.sync_visibility();
    }

    fn rebuild_tray(&self, model: &ShellModel) {
        self.tray.rebuild(
            model,
            self.layout.current_rail_w.get(),
            &self.active_popover,
        );
    }

    /// Open a styled GTK4 `Popover` menu for a fetched `com.canonical.dbusmenu` tree
    /// (falling back cleanly to a transient standalone Layer-Shell popup when `niridesk-stage`
    /// owns the optical rail and GTK4 rail islands are suspended).
    pub fn present_tray_menu(
        &self,
        registered_id: &str,
        menu_path: &str,
        root: &TrayMenuNode,
        locale: UiLocale,
        stage_anchor_xy: Option<(i32, i32)>,
    ) {
        if self.host.stage_suspended.get() {
            self.tray.present_standalone_menu(
                registered_id,
                menu_path,
                root,
                locale,
                self.layout.current_edge.get(),
                self.layout.current_rail_w.get(),
                stage_anchor_xy,
            );
            return;
        }
        self.tray.present_menu(
            registered_id,
            menu_path,
            root,
            locale,
            self.host.tray_popover_window(),
            &self.active_popover,
        );
    }

    /// Toggle or open the non-focus-stealing Cast quick control overlay (`KeyboardMode::None`).
    pub fn toggle_cast_menu(&self, model: &ShellModel) {
        if self.cast_menu.is_open() {
            self.cast_menu.dismiss();
        } else {
            self.cast_menu.present(model);
        }
    }

    /// Dismiss the Cast quick control overlay when casts stop or another surface opens.
    pub fn dismiss_cast_menu(&self) {
        self.cast_menu.dismiss();
    }

    /// Refresh the Cast quick menu in-place if it is currently visible and casts remain active.
    pub fn sync_cast_menu_if_open(&self, model: &ShellModel) {
        if self.cast_menu.is_open() {
            if model.niri.casts.is_empty() {
                self.cast_menu.dismiss();
            } else {
                self.cast_menu.present(model);
            }
        }
    }
}
