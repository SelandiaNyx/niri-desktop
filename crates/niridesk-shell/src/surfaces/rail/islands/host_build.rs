//! Island window construction, pixel-budget app-group solver, monitor sync, and live section
//! reparenting between `FloatingIslands` and `UnifiedSpine`.

use std::cell::Cell;
use std::rc::Rc;

use gdk4::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};

use super::RailIslandHost;
use crate::surfaces::{init_layer_window, resolve_primary_gdk_monitor, sync_window_monitor};

/// Detach `widget` cleanly from whichever `gtk4::Box` or `gtk4::Window` currently owns it.
fn detach_widget(widget: &impl IsA<gtk4::Widget>) {
    let w = widget.as_ref();
    let Some(parent) = w.parent() else {
        return;
    };
    if let Ok(b) = parent.clone().downcast::<gtk4::Box>() {
        b.remove(w);
    } else if let Ok(win) = parent.downcast::<gtk4::Window>() {
        win.set_child(None::<&gtk4::Widget>);
    }
}

/// Pure pixel-budget solver computing the maximum running-app icons that fit in `apps_window`
/// without encroaching on the centered Dynamic Island (`center_window`), guaranteed safe across
/// `1280×720`, `1920×1080`, `2560×1440`, and `3840×2160 @ 1.0×..2.0×`.
pub(crate) fn compute_max_visible_app_groups(
    monitor_span_px: i32,
    inset_px: i32,
    nav_extent_px: i32,
    island_gap_px: i32,
    center_extent_px: i32,
    cell_step_px: i32,
) -> usize {
    let span = monitor_span_px.max(600);
    let half_span = span / 2;
    let center_half = (center_extent_px.max(56) / 2) + 14;
    let available = half_span
        .saturating_sub(inset_px.max(0))
        .saturating_sub(nav_extent_px.max(0))
        .saturating_sub(island_gap_px.max(0))
        .saturating_sub(center_half)
        .saturating_sub(16);
    let step = cell_step_px.max(30);
    if available <= step {
        return 1;
    }
    (available.saturating_sub(12) / step).clamp(1, 12) as usize
}

impl RailIslandHost {
    pub fn new(
        app: &gtk4::Application,
        loc: UiLocale,
        edge: DockEdge,
        style: RailStyle,
        zone_gap: i32,
        inset: i32,
        island_gap: i32,
    ) -> Self {
        let nav_window = gtk4::ApplicationWindow::new(app);
        nav_window.set_title(Some(tr(loc, "NiriDesk 空间侧栏", "NiriDesk Spatial Rail")));
        init_layer_window(&nav_window, "niridesk-rail", Layer::Top, KeyboardMode::None);

        let apps_window = gtk4::ApplicationWindow::new(app);
        apps_window.set_title(Some(tr(loc, "NiriDesk 运行中应用", "NiriDesk Running Apps")));
        init_layer_window(
            &apps_window,
            "niridesk-rail-apps",
            Layer::Top,
            KeyboardMode::None,
        );

        let center_window = gtk4::ApplicationWindow::new(app);
        center_window.set_title(Some(tr(loc, "NiriDesk 时钟与动态岛", "NiriDesk Clock Pulse")));
        init_layer_window(
            &center_window,
            "niridesk-rail-center",
            Layer::Top,
            KeyboardMode::None,
        );

        let telemetry_window = gtk4::ApplicationWindow::new(app);
        telemetry_window.set_title(Some(tr(
            loc,
            "NiriDesk 硬件遥测与托盘",
            "NiriDesk Telemetry & Tray",
        )));
        init_layer_window(
            &telemetry_window,
            "niridesk-rail-telemetry",
            Layer::Top,
            KeyboardMode::None,
        );

        let end_window = gtk4::ApplicationWindow::new(app);
        end_window.set_title(Some(tr(
            loc,
            "NiriDesk 系统控制岛",
            "NiriDesk System Controls",
        )));
        init_layer_window(
            &end_window,
            "niridesk-rail-end",
            Layer::Top,
            KeyboardMode::None,
        );

        let root_center = gtk4::CenterBox::new();
        root_center.set_orientation(gtk4::Orientation::Vertical);
        root_center.add_css_class("nd-rail");

        let spine_start_box = gtk4::Box::new(gtk4::Orientation::Vertical, zone_gap);
        spine_start_box.set_halign(gtk4::Align::Center);
        spine_start_box.set_valign(gtk4::Align::Center);

        let spine_center_box = gtk4::Box::new(gtk4::Orientation::Vertical, zone_gap);
        spine_center_box.set_halign(gtk4::Align::Center);
        spine_center_box.set_valign(gtk4::Align::Center);

        let spine_end_box = gtk4::Box::new(gtk4::Orientation::Vertical, zone_gap);
        spine_end_box.set_halign(gtk4::Align::Center);
        spine_end_box.set_valign(gtk4::Align::Center);

        root_center.set_start_widget(Some(&spine_start_box));
        root_center.set_center_widget(Some(&spine_center_box));
        root_center.set_end_widget(Some(&spine_end_box));

        let make_island_box = |extra_cls: &str, spacing: i32| {
            let b = gtk4::Box::new(gtk4::Orientation::Vertical, spacing);
            b.add_css_class("nd-rail-island");
            b.add_css_class(extra_cls);
            b.set_halign(gtk4::Align::Center);
            b.set_valign(gtk4::Align::Center);
            b
        };

        let nav_island = make_island_box("nd-rail-island-nav", 5);
        let apps_island = make_island_box("nd-rail-island-apps", 4);
        let center_island = make_island_box("nd-rail-island-center", 5);
        let telemetry_island = make_island_box("nd-rail-island-telemetry", 5);
        let end_island = make_island_box("nd-rail-island-end", 5);

        let telemetry_tray_divider = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        telemetry_tray_divider.add_css_class("nd-rail-divider");
        telemetry_tray_divider.set_halign(gtk4::Align::Center);
        telemetry_tray_divider.set_valign(gtk4::Align::Center);
        telemetry_tray_divider.set_visible(false);

        let end_actions_divider = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        end_actions_divider.add_css_class("nd-rail-divider");
        end_actions_divider.set_halign(gtk4::Align::Center);
        end_actions_divider.set_valign(gtk4::Align::Center);

        apps_window.set_child(Some(&apps_island));
        center_window.set_child(Some(&center_island));
        telemetry_window.set_child(Some(&telemetry_island));
        end_window.set_child(Some(&end_island));

        let host = Self {
            nav_window,
            apps_window,
            center_window,
            telemetry_window,
            end_window,
            root_center,
            spine_start_box,
            spine_center_box,
            spine_end_box,
            nav_island,
            apps_island,
            center_island,
            telemetry_island,
            end_island,
            telemetry_tray_divider,
            end_actions_divider,
            active_style: Rc::new(Cell::new(style)),
            active_edge: Rc::new(Cell::new(edge)),
            active_inset: Rc::new(Cell::new(inset)),
            active_island_gap: Rc::new(Cell::new(island_gap)),
            last_apps_offset: Rc::new(Cell::new(-1)),
            last_telemetry_offset: Rc::new(Cell::new(-1)),
            has_running_apps: Rc::new(Cell::new(false)),
            has_telemetry_or_tray: Rc::new(Cell::new(true)),
            rail_visible: Rc::new(Cell::new(true)),
            stage_suspended: Rc::new(Cell::new(false)),
            remap_gen: Rc::new(Cell::new(0)),
            hide_gens: std::array::from_fn(|_| Rc::new(Cell::new(0))),
        };

        // Wire reactive `GdkSurface::connect_layout` on `nav_window`, `center_window`, and
        // `end_window` using weak GTK handles so neither `connect_realize` nor `connect_layout`
        // pins the 5 island windows in a strong reference cycle.
        let nav_w_weak = host.nav_window.downgrade();
        let apps_w_weak = host.apps_window.downgrade();
        let tele_w_weak = host.telemetry_window.downgrade();
        let end_w_weak = host.end_window.downgrade();
        let nav_i_weak = host.nav_island.downgrade();
        let end_i_weak = host.end_island.downgrade();
        let style_ref = Rc::clone(&host.active_style);
        let edge_ref = Rc::clone(&host.active_edge);
        let inset_ref = Rc::clone(&host.active_inset);
        let gap_ref = Rc::clone(&host.active_island_gap);
        let last_apps_ref = Rc::clone(&host.last_apps_offset);
        let last_tele_ref = Rc::clone(&host.last_telemetry_offset);
        for win_ref in [&host.nav_window, &host.center_window, &host.end_window] {
            let nav_w = nav_w_weak.clone();
            let apps_w = apps_w_weak.clone();
            let tele_w = tele_w_weak.clone();
            let end_w = end_w_weak.clone();
            let nav_i = nav_i_weak.clone();
            let end_i = end_i_weak.clone();
            let style_c = Rc::clone(&style_ref);
            let edge_c = Rc::clone(&edge_ref);
            let inset_c = Rc::clone(&inset_ref);
            let gap_c = Rc::clone(&gap_ref);
            let last_apps_c = Rc::clone(&last_apps_ref);
            let last_tele_c = Rc::clone(&last_tele_ref);
            win_ref.connect_realize(move |win| {
                if let Some(surf) = win.surface() {
                    let (nw, aw, tw, ew) = (nav_w.clone(), apps_w.clone(), tele_w.clone(), end_w.clone());
                    let (ni, ei) = (nav_i.clone(), end_i.clone());
                    let (st, ed, ins, gp) = (Rc::clone(&style_c), Rc::clone(&edge_c), Rc::clone(&inset_c), Rc::clone(&gap_c));
                    let (la, lt) = (Rc::clone(&last_apps_c), Rc::clone(&last_tele_c));
                    surf.connect_layout(move |_, _, _| {
                        if !st.get().is_floating() || !crate::wayland_bridge::layer_shell_supported() {
                            return;
                        }
                        let (Some(nav_win), Some(apps_win), Some(tele_win), Some(end_win), Some(nav_box), Some(end_box)) =
                            (nw.upgrade(), aw.upgrade(), tw.upgrade(), ew.upgrade(), ni.upgrade(), ei.upgrade())
                        else {
                            return;
                        };
                        let edge = ed.get();
                        let horizontal = edge.is_horizontal();
                        let (inset, gap) = (ins.get(), gp.get());
                        let (start_e, end_e) = match edge {
                            DockEdge::Left | DockEdge::Right => (gtk4_layer_shell::Edge::Top, gtk4_layer_shell::Edge::Bottom),
                            DockEdge::Top | DockEdge::Bottom => (gtk4_layer_shell::Edge::Left, gtk4_layer_shell::Edge::Right),
                        };
                        let orient = if horizontal { gtk4::Orientation::Horizontal } else { gtk4::Orientation::Vertical };
                        let measure = |w: &gtk4::ApplicationWindow, b: &gtk4::Box| -> i32 {
                            let (_, nat, _, _) = b.measure(orient, -1);
                            if nat > 16 { nat } else { (if horizontal { w.width() } else { w.height() }).max(48) }
                        };
                        let apps_off = inset + measure(&nav_win, &nav_box) + gap;
                        if la.get() != apps_off {
                            la.set(apps_off);
                            apps_win.set_margin(start_e, apps_off);
                        }
                        let tele_off = inset + measure(&end_win, &end_box) + gap;
                        if lt.get() != tele_off {
                            lt.set(tele_off);
                            tele_win.set_margin(end_e, tele_off);
                        }
                    });
                }
            });
        }

        for win_ref in host.all_windows() {
            crate::wayland_bridge::register_gl_reclaim_surface(win_ref);
        }

        host
    }

    /// Update localized window titles on all 5 island windows.
    pub fn set_titles(&self, loc: UiLocale) {
        self.nav_window
            .set_title(Some(tr(loc, "NiriDesk 空间侧栏", "NiriDesk Spatial Rail")));
        self.apps_window
            .set_title(Some(tr(loc, "NiriDesk 运行中应用", "NiriDesk Running Apps")));
        self.center_window
            .set_title(Some(tr(loc, "NiriDesk 时钟与动态岛", "NiriDesk Clock Pulse")));
        self.telemetry_window.set_title(Some(tr(
            loc,
            "NiriDesk 硬件遥测与托盘",
            "NiriDesk Telemetry & Tray",
        )));
        self.end_window.set_title(Some(tr(
            loc,
            "NiriDesk 系统控制岛",
            "NiriDesk System Controls",
        )));
    }

    /// Borrow all 5 island windows (navigation primary first).
    pub fn all_windows(&self) -> [&gtk4::ApplicationWindow; 5] {
        [
            &self.nav_window,
            &self.apps_window,
            &self.center_window,
            &self.telemetry_window,
            &self.end_window,
        ]
    }

    /// Return the owning `ApplicationWindow` for running-apps popovers (`apps_window` in floating
    /// mode, `nav_window` in classic unified spine mode).
    pub fn apps_popover_window(&self) -> &gtk4::ApplicationWindow {
        if self.active_style.get().is_floating() {
            &self.apps_window
        } else {
            &self.nav_window
        }
    }

    /// Return the owning `ApplicationWindow` for SNI tray popovers (`telemetry_window` in floating
    /// mode, `nav_window` in classic unified spine mode).
    pub fn tray_popover_window(&self) -> &gtk4::ApplicationWindow {
        if self.active_style.get().is_floating() {
            &self.telemetry_window
        } else {
            &self.nav_window
        }
    }

    /// Rebind all 5 island windows to `target` monitor during display hotplug.
    pub fn sync_monitor(&self, target: Option<&gdk4::Monitor>) {
        for win in self.all_windows() {
            sync_window_monitor(win, target);
        }
    }

    /// Only a window initialized as a layer surface has a layer monitor.
    /// Offscreen displays and a disappearing compositor still have GDK
    /// geometry, or use the minimum app budget while no output is known.
    fn active_monitor_span_px(&self, horizontal: bool) -> i32 {
        let bound = crate::wayland_bridge::layer_shell_supported()
            && self.nav_window.is_layer_window();
        bound
            .then(|| self.nav_window.monitor())
            .flatten()
            .filter(|m| m.is_valid())
            .or_else(|| gdk4::Display::default().and_then(|d| resolve_primary_gdk_monitor(&d)))
            .map(|m| {
                let geom = m.geometry();
                if horizontal { geom.width() } else { geom.height() }
            })
            .unwrap_or_default()
    }

    /// Compute the maximum visible running-app icon groups for the current display & island layout.
    pub fn max_visible_app_groups(&self, horizontal: bool, rail_w: i32) -> usize {
        if !self.active_style.get().is_floating() {
            return 12;
        }
        let mon_span = self.active_monitor_span_px(horizontal);
        let nav_extent =
            self.measure_island_main_extent(&self.nav_window, &self.nav_island, horizontal);
        let center_extent =
            self.measure_island_main_extent(&self.center_window, &self.center_island, horizontal);
        let cell_step = (rail_w - 6).clamp(32, 48);
        compute_max_visible_app_groups(
            mon_span,
            self.active_inset.get(),
            nav_extent,
            self.active_island_gap.get(),
            center_extent,
            cell_step,
        )
    }

    /// Measure an island's current main-axis extent (combining natural GTK4 measure + live surface
    /// size so frame 0 placement and post-layout updates are both exact).
    pub(super) fn measure_island_main_extent(
        &self,
        win: &gtk4::ApplicationWindow,
        island: &gtk4::Box,
        horizontal: bool,
    ) -> i32 {
        let orient = if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        };
        let (_, nat, _, _) = island.measure(orient, -1);
        let live = if horizontal { win.width() } else { win.height() };
        if nat > 16 {
            // Prefer GTK4's live natural measure so islands shrink immediately when items close
            // rather than sticking at stale `live.max(nat)` heights.
            nat
        } else {
            live.max(48)
        }
    }

    /// Mount the 5 functional section groups into either the 5 floating glass island windows
    /// (`FloatingIslands`) or the classic 3-zone `root_center` inside `nav_window` (`UnifiedSpine`).
    // Mounts all 5 rail section widget groups in one call (13 args + &self) to keep ownership clear.
    #[allow(clippy::too_many_arguments)]
    pub fn mount_sections(
        &self,
        style: RailStyle,
        brand_btn: &gtk4::Button,
        start_divider: &gtk4::Box,
        workspaces_box: &gtk4::Box,
        running_apps_box: &gtk4::Box,
        clock_btn: &gtk4::Button,
        record_pill_btn: &gtk4::Button,
        cast_pill_btn: &gtk4::Button,
        activity_capsule: &gtk4::Box,
        telemetry_pod: &gtk4::Box,
        tray_box: &gtk4::Box,
        controls_pod: &gtk4::Box,
        actions_pod: &gtk4::Box,
    ) {
        self.active_style.set(style);

        for w in [
            brand_btn.upcast_ref::<gtk4::Widget>(),
            start_divider.upcast_ref(),
            workspaces_box.upcast_ref(),
            running_apps_box.upcast_ref(),
            clock_btn.upcast_ref(),
            record_pill_btn.upcast_ref(),
            cast_pill_btn.upcast_ref(),
            activity_capsule.upcast_ref(),
            telemetry_pod.upcast_ref(),
            self.telemetry_tray_divider.upcast_ref(),
            tray_box.upcast_ref(),
            controls_pod.upcast_ref(),
            self.end_actions_divider.upcast_ref(),
            actions_pod.upcast_ref(),
        ] {
            detach_widget(w);
        }

        match style {
            RailStyle::FloatingIslands => {
                detach_widget(&self.root_center);
                self.nav_island.append(brand_btn);
                self.nav_island.append(start_divider);
                self.nav_island.append(workspaces_box);

                self.apps_island.append(running_apps_box);

                self.center_island.append(clock_btn);
                self.center_island.append(record_pill_btn);
                self.center_island.append(cast_pill_btn);
                self.center_island.append(activity_capsule);

                self.telemetry_island.append(telemetry_pod);
                self.telemetry_island.append(&self.telemetry_tray_divider);
                self.telemetry_island.append(tray_box);

                self.end_island.append(controls_pod);
                self.end_island.append(&self.end_actions_divider);
                self.end_island.append(actions_pod);

                self.nav_window.set_child(Some(&self.nav_island));
            }
            RailStyle::UnifiedSpine => {
                detach_widget(&self.nav_island);
                self.spine_start_box.append(brand_btn);
                self.spine_start_box.append(start_divider);
                self.spine_start_box.append(workspaces_box);
                self.spine_start_box.append(running_apps_box);

                self.spine_center_box.append(clock_btn);
                self.spine_center_box.append(record_pill_btn);
                self.spine_center_box.append(cast_pill_btn);
                self.spine_center_box.append(activity_capsule);

                self.spine_end_box.append(telemetry_pod);
                self.spine_end_box.append(tray_box);
                self.spine_end_box.append(controls_pod);
                self.spine_end_box.append(actions_pod);

                self.nav_window.set_child(Some(&self.root_center));
            }
        }
    }
}
