//! Compositor-Native Multi-Island Layer-Shell Host (`NiriDesk Spatial Islands`).
//!
//! ## What This Module Owns
//! - Five independent `zwlr_layer_shell_v1` `gtk4::ApplicationWindow` islands when
//!   `RailStyle::FloatingIslands` is active:
//!   1. `nav_window` (`"niridesk-rail"`): Brand emblem + Fluid Morphing Workspaces (`Start`).
//!   2. `apps_window` (`"niridesk-rail-apps"`): Elastic Running Applications Dock (0px / unmapped
//!      when zero windows exist; dynamically capped to monitor geometry so it never touches Center).
//!   3. `center_window` (`"niridesk-rail-center"`): Single-edge centered Dynamic Island (Clock +
//!      Recording/Media/Activity Pulse) owning the **single authoritative `exclusive_zone`**.
//!   4. `telemetry_window` (`"niridesk-rail-telemetry"`): 4-cell Cairo Micro-Meter Telemetry +
//!      SNI System Tray (unmapped when both telemetry is hidden and tray is empty).
//!   5. `end_window` (`"niridesk-rail-end"`): Unified Quick Controls + System Actions (`End`).
//! - Zero-duplication live reparenting (`sync_style_tree`) between `RailStyle::FloatingIslands`
//!   and `RailStyle::UnifiedSpine` (classic continuous 3-edge bar hosted inside `nav_window`).
//! - Reactive sibling margin offset synchronization (`sync_dynamic_offsets` + `GdkSurface::connect_layout`)
//!   keeping `apps_window` positioned cleanly after `nav_window` and `telemetry_window` positioned
//!   cleanly before `end_window` across all 4 `DockEdge`s and any DPI / resolution (`720p`..`4K`).
//!
//! ## What This Module Does NOT Own
//! - Individual widget content construction (`workspaces`, `running_apps`, `telemetry`,
//!   `sni_tray_ui`, `status_pills`) or IPC/daemon event dispatch (`daemon/*`).
//!
//! ## Wayland & Exclusive-Zone Invariants
//! - In `FloatingIslands` mode, ONLY `center_window` (anchored to a single edge) calls
//!   `auto_exclusive_zone_enable()`, reserving `rail_w + inset` exactly once. All 4 sibling islands
//!   set `exclusive_zone = -1` with identical `margin(primary_edge, inset)` so every island aligns
//!   pixel-for-pixel along the same screen axis with zero 5× exclusive-zone inflation.
//! - Between islands there is literally NO `wl_surface`, guaranteeing 100% unblurred, click-through
//!   wallpaper and pixel-exact Niri 26.04 per-island rounded blur and hardware shadows.

use std::cell::Cell;
use std::rc::Rc;

use gdk4::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};

use crate::surfaces::{
    disarm_window_tooltip_query, init_layer_window, resolve_primary_gdk_monitor,
    sync_window_monitor, unmap_window_when_frame_idle,
};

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
    let available = half_span - inset_px - nav_extent_px - island_gap_px - center_half - 16;
    if available <= cell_step_px {
        return 1;
    }
    let step = cell_step_px.max(30);
    ((available - 12) / step).clamp(1, 12) as usize
}

/// Five coordinated Layer-Shell windows + root island containers supporting live switching between
/// `RailStyle::FloatingIslands` and `RailStyle::UnifiedSpine`.
#[derive(Clone)]
pub(super) struct RailIslandHost {
    /// Primary navigation island (`"niridesk-rail"`, also hosts `root_center` in `UnifiedSpine`).
    pub nav_window: gtk4::ApplicationWindow,
    pub apps_window: gtk4::ApplicationWindow,
    pub center_window: gtk4::ApplicationWindow,
    pub telemetry_window: gtk4::ApplicationWindow,
    pub end_window: gtk4::ApplicationWindow,

    /// Classic continuous 3-edge spine container (used only in `RailStyle::UnifiedSpine`).
    pub root_center: gtk4::CenterBox,
    pub spine_start_box: gtk4::Box,
    pub spine_center_box: gtk4::Box,
    pub spine_end_box: gtk4::Box,

    /// Floating glass island wrappers (`FloatingIslands` mode).
    pub nav_island: gtk4::Box,
    pub apps_island: gtk4::Box,
    pub center_island: gtk4::Box,
    pub telemetry_island: gtk4::Box,
    pub end_island: gtk4::Box,
    pub telemetry_tray_divider: gtk4::Box,
    pub end_actions_divider: gtk4::Box,

    pub active_style: Rc<Cell<RailStyle>>,
    pub active_edge: Rc<Cell<DockEdge>>,
    pub active_inset: Rc<Cell<i32>>,
    pub active_island_gap: Rc<Cell<i32>>,
    last_apps_offset: Rc<Cell<i32>>,
    last_telemetry_offset: Rc<Cell<i32>>,
    pub has_running_apps: Rc<Cell<bool>>,
    pub has_telemetry_or_tray: Rc<Cell<bool>>,
    pub rail_visible: Rc<Cell<bool>>,
    /// `true` while `niridesk-stage --role full` owns the optical Spatial Rail so all 5 GTK4
    /// rail islands remain hidden and unrealized (reclaiming 5 EGL/Vulkan swapchains).
    pub stage_suspended: Rc<Cell<bool>>,
    /// Monotonic generation cancelling stale deferred edge/style remaps ONLY on layout changes.
    remap_gen: Rc<Cell<u64>>,
    /// Per-island monotonic generations cancelling stale deferred hides without aborting remaps.
    hide_gens: [Rc<Cell<u64>>; 5],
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
        // `end_window` so whenever workspaces, recording/activity pills, or wireless badges resize
        // an island, sibling offsets and `max_visible_app_groups` track pixel-for-pixel.
        for win_ref in [&host.nav_window, &host.center_window, &host.end_window] {
            let host_cb = host.clone();
            win_ref.connect_realize(move |win| {
                if let Some(surf) = win.surface() {
                    let h = host_cb.clone();
                    surf.connect_layout(move |_, _, _| {
                        h.sync_dynamic_offsets();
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

    /// Measure the active monitor's primary span along the rail axis (falls back to `1080` headless).
    pub fn active_monitor_span_px(&self, horizontal: bool) -> i32 {
        let mon = self
            .nav_window
            .monitor()
            .filter(|m| m.is_valid())
            .or_else(|| gdk4::Display::default().and_then(|d| resolve_primary_gdk_monitor(&d)));
        if let Some(m) = mon {
            let geom = m.geometry();
            if horizontal {
                geom.width().max(640)
            } else {
                geom.height().max(600)
            }
        } else if horizontal {
            1920
        } else {
            1080
        }
    }

    /// Compute the maximum visible running-app icon groups for the current display & island layout.
    pub fn max_visible_app_groups(&self, horizontal: bool, rail_w: i32) -> usize {
        if !self.active_style.get().is_floating() {
            return 12;
        }
        let mon_span = self.active_monitor_span_px(horizontal);
        let nav_extent = self.measure_island_main_extent(&self.nav_window, &self.nav_island, horizontal);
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
    fn measure_island_main_extent(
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

    fn bump_remap_gen(&self) -> u64 {
        let next = self.remap_gen.get().wrapping_add(1);
        self.remap_gen.set(next);
        next
    }

    fn island_hide_gen(&self, idx: usize) -> &Rc<Cell<u64>> {
        &self.hide_gens[idx]
    }

    fn bump_hide_gen(&self, idx: usize) -> u64 {
        let slot = self.island_hide_gen(idx);
        let next = slot.get().wrapping_add(1);
        slot.set(next);
        next
    }

    fn defer_hide_island(&self, idx: usize, win: &gtk4::ApplicationWindow) {
        // Clear pointer hit-targeting and disarm any pending GTK4 tooltip timeout before
        // hiding/unmapping so GTK4 never invokes `gdk_surface_get_device_position(NULL)`.
        disarm_window_tooltip_query(win);
        if !win.is_visible() {
            if win.is_realized() && !win.is_mapped() && !self.island_should_be_visible(idx) {
                let was_gl = crate::wayland_bridge::window_uses_gl_renderer(win);
                WidgetExt::unrealize(win);
                if was_gl {
                    crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                }
            }
            return;
        }
        let hide_id = self.bump_hide_gen(idx);
        let gen_ref = Rc::clone(self.island_hide_gen(idx));
        let gen_reclaim = Rc::clone(&gen_ref);
        let win_reclaim = win.clone();
        let host_reclaim = self.clone();
        unmap_window_when_frame_idle(
            win.clone(),
            move || gen_ref.get() == hide_id,
            move || {
                // Reclaim hidden satellite island Mesa EGL swapchain / DMA-BUF buffers after a
                // brief idle beat so `UnifiedSpine` mode (and rapid style transitions) never pin
                // stale multi-buffered GPU surfaces indefinitely.
                glib::source::timeout_add_local_full(
                    std::time::Duration::from_millis(crate::daemon::island_reclaim_delay_ms(idx)),
                    glib::Priority::LOW,
                    move || {
                        if gen_reclaim.get() == hide_id
                            && !host_reclaim.island_should_be_visible(idx)
                            && !win_reclaim.is_visible()
                            && !win_reclaim.is_mapped()
                            && win_reclaim.is_realized()
                        {
                            let was_gl =
                                crate::wayland_bridge::window_uses_gl_renderer(&win_reclaim);
                            WidgetExt::unrealize(&win_reclaim);
                            if was_gl {
                                crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                            }
                            crate::daemon::schedule_coalesced_allocator_trim();
                        }
                        glib::ControlFlow::Break
                    },
                );
            },
        );
    }
}

/// Pure visibility predicate for island index `0..=4` (`nav`, `apps`, `center`, `telemetry`, `end`).
pub(crate) fn compute_island_should_be_visible(
    rail_visible: bool,
    style: RailStyle,
    has_running_apps: bool,
    has_telemetry_or_tray: bool,
    idx: usize,
) -> bool {
    if !rail_visible {
        return false;
    }
    match style {
        RailStyle::UnifiedSpine => idx == 0,
        RailStyle::FloatingIslands => match idx {
            0 | 2 | 4 => true,
            1 => has_running_apps,
            3 => has_telemetry_or_tray,
            _ => false,
        },
    }
}

impl RailIslandHost {
    pub(super) fn island_should_be_visible(&self, idx: usize) -> bool {
        if self.stage_suspended.get() {
            return false;
        }
        compute_island_should_be_visible(
            self.rail_visible.get(),
            self.active_style.get(),
            self.has_running_apps.get(),
            self.has_telemetry_or_tray.get(),
            idx,
        )
    }

    /// Suspend or restore all 5 GTK4 Rail island windows during `niridesk-stage --role full` handoff.
    ///
    /// When `suspended == true`, waits for frame-idle on each mapped island, unmaps it cleanly, and
    /// calls `WidgetExt::unrealize` + GL DMA-BUF reclaim + `malloc_trim(0)`. When `false`, restores
    /// GTK4 Rail immediately for zero-downtime fallback if `niridesk-stage` exits.
    pub fn set_stage_suspended(&self, suspended: bool) {
        if self.stage_suspended.get() == suspended {
            return;
        }
        self.stage_suspended.set(suspended);
        let _ = self.bump_remap_gen();
        if suspended {
            for (idx, win) in self.all_windows().into_iter().enumerate() {
                self.defer_hide_island(idx, win);
            }
        } else {
            self.sync_visibility();
            self.sync_dynamic_offsets();
        }
    }

    fn defer_remap_island(&self, idx: usize, win: &gtk4::ApplicationWindow, remap_id: u64) {
        if !win.is_visible() || !self.island_should_be_visible(idx) {
            return;
        }
        let gen_ref = Rc::clone(&self.remap_gen);
        let win_remap = win.clone();
        let host_remap = self.clone();
        unmap_window_when_frame_idle(
            win.clone(),
            move || gen_ref.get() == remap_id,
            move || {
                // Re-check current visibility flags so an empty elastic island (`apps` / `telemetry`)
                // hidden during the frame-idle window is never resurrected by a stale remap callback.
                if host_remap.island_should_be_visible(idx) {
                    win_remap.set_can_target(true);
                    win_remap.set_visible(true);
                    host_remap.sync_dynamic_offsets();
                }
            },
        );
    }

    /// Update edge CSS classes, island orientations, Layer-Shell anchors, exclusive zones, and
    /// dynamic sibling margins for all 5 windows.
    pub fn apply_anchors_and_orientation(
        &self,
        style: RailStyle,
        edge: DockEdge,
        rail_w: i32,
        inset: i32,
        island_gap: i32,
        remap_for_layout_change: bool,
    ) {
        let remap_id = self.bump_remap_gen();
        self.active_style.set(style);
        self.active_edge.set(edge);
        self.active_inset.set(inset);
        self.active_island_gap.set(island_gap);
        self.last_apps_offset.set(-1);
        self.last_telemetry_offset.set(-1);

        let horizontal = edge.is_horizontal();
        let orient = if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        };

        // Sync `.edge-{left,right,top,bottom}` on BOTH classic `root_center` and every floating island
        for w in [
            self.root_center.upcast_ref::<gtk4::Widget>(),
            self.nav_island.upcast_ref(),
            self.apps_island.upcast_ref(),
            self.center_island.upcast_ref(),
            self.telemetry_island.upcast_ref(),
            self.end_island.upcast_ref(),
        ] {
            for cls in ["edge-left", "edge-right", "edge-top", "edge-bottom"] {
                w.remove_css_class(cls);
            }
            w.add_css_class(edge.css_class());
        }

        self.root_center.set_orientation(orient);
        for b in [
            &self.spine_start_box,
            &self.spine_center_box,
            &self.spine_end_box,
            &self.nav_island,
            &self.apps_island,
            &self.center_island,
            &self.telemetry_island,
            &self.end_island,
        ] {
            b.set_orientation(orient);
        }

        let cross_w = if horizontal { -1 } else { rail_w };
        let cross_h = if horizontal { rail_w } else { -1 };
        self.root_center.set_size_request(cross_w, cross_h);
        for island in [
            &self.nav_island,
            &self.apps_island,
            &self.center_island,
            &self.telemetry_island,
            &self.end_island,
        ] {
            island.set_size_request(cross_w, cross_h);
        }

        match style {
            RailStyle::FloatingIslands => {
                // Setting the non-cross axis default size to `1` tells gtk4-layer-shell to hug
                // each island's exact minimal content bounds with zero extra transparent border.
                let def_w = if horizontal { 1 } else { rail_w };
                let def_h = if horizontal { rail_w } else { 1 };
                for win in self.all_windows() {
                    win.set_default_size(def_w, def_h);
                }

                if gtk4_layer_shell::is_supported() {
                    let (primary, start_edge, end_edge) = match edge {
                        DockEdge::Left => (Edge::Left, Edge::Top, Edge::Bottom),
                        DockEdge::Right => (Edge::Right, Edge::Top, Edge::Bottom),
                        DockEdge::Top => (Edge::Top, Edge::Left, Edge::Right),
                        DockEdge::Bottom => (Edge::Bottom, Edge::Left, Edge::Right),
                    };

                    let reset_win = |w: &gtk4::ApplicationWindow| {
                        for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                            w.set_anchor(e, false);
                            w.set_margin(e, 0);
                        }
                    };

                    // 1. Center Dynamic Island: anchored ONLY to `primary` -> auto-centered + owns
                    //    the single authoritative `exclusive_zone` (`rail_w + inset`).
                    reset_win(&self.center_window);
                    self.center_window.set_anchor(primary, true);
                    self.center_window.set_margin(primary, inset);
                    self.center_window.auto_exclusive_zone_enable();

                    // 2. Navigation Island (`niridesk-rail`): `primary + start_edge`, `exclusive_zone = -1`
                    reset_win(&self.nav_window);
                    self.nav_window.set_anchor(primary, true);
                    self.nav_window.set_anchor(start_edge, true);
                    self.nav_window.set_margin(primary, inset);
                    self.nav_window.set_margin(start_edge, inset);
                    self.nav_window.set_exclusive_zone(-1);

                    // 3. Running Apps Island: `primary + start_edge`, offset after `nav_window`
                    reset_win(&self.apps_window);
                    self.apps_window.set_anchor(primary, true);
                    self.apps_window.set_anchor(start_edge, true);
                    self.apps_window.set_margin(primary, inset);
                    self.apps_window.set_exclusive_zone(-1);

                    // 4. End System Controls Island: `primary + end_edge`, `exclusive_zone = -1`
                    reset_win(&self.end_window);
                    self.end_window.set_anchor(primary, true);
                    self.end_window.set_anchor(end_edge, true);
                    self.end_window.set_margin(primary, inset);
                    self.end_window.set_margin(end_edge, inset);
                    self.end_window.set_exclusive_zone(-1);

                    // 5. Telemetry & Tray Island: `primary + end_edge`, offset before `end_window`
                    reset_win(&self.telemetry_window);
                    self.telemetry_window.set_anchor(primary, true);
                    self.telemetry_window.set_anchor(end_edge, true);
                    self.telemetry_window.set_margin(primary, inset);
                    self.telemetry_window.set_exclusive_zone(-1);
                }

                self.sync_dynamic_offsets();
                self.sync_visibility();

                if remap_for_layout_change {
                    for (idx, win) in self.all_windows().into_iter().enumerate() {
                        if win.is_visible() && self.island_should_be_visible(idx) {
                            self.defer_remap_island(idx, win, remap_id);
                        }
                    }
                }
            }
            RailStyle::UnifiedSpine => {
                // Frame-clock-safe hide for the 4 secondary island windows; stretch `nav_window`
                // (`niridesk-rail`) along all 3 edges.
                for (idx, secondary) in [
                    (1, &self.apps_window),
                    (2, &self.center_window),
                    (3, &self.telemetry_window),
                    (4, &self.end_window),
                ] {
                    self.defer_hide_island(idx, secondary);
                }
                self.nav_window.set_default_size(
                    if horizontal { 0 } else { rail_w },
                    if horizontal { rail_w } else { 0 },
                );
                if gtk4_layer_shell::is_supported() {
                    for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                        self.nav_window.set_anchor(e, false);
                        self.nav_window.set_margin(e, 0);
                    }
                    let spine_inset = inset;
                    match edge {
                        DockEdge::Left => {
                            self.nav_window.set_anchor(Edge::Left, true);
                            self.nav_window.set_anchor(Edge::Top, true);
                            self.nav_window.set_anchor(Edge::Bottom, true);
                            self.nav_window.set_margin(Edge::Left, spine_inset);
                            self.nav_window.set_margin(Edge::Top, spine_inset);
                            self.nav_window.set_margin(Edge::Bottom, spine_inset);
                        }
                        DockEdge::Right => {
                            self.nav_window.set_anchor(Edge::Right, true);
                            self.nav_window.set_anchor(Edge::Top, true);
                            self.nav_window.set_anchor(Edge::Bottom, true);
                            self.nav_window.set_margin(Edge::Right, spine_inset);
                            self.nav_window.set_margin(Edge::Top, spine_inset);
                            self.nav_window.set_margin(Edge::Bottom, spine_inset);
                        }
                        DockEdge::Top => {
                            self.nav_window.set_anchor(Edge::Left, true);
                            self.nav_window.set_anchor(Edge::Right, true);
                            self.nav_window.set_anchor(Edge::Top, true);
                            self.nav_window.set_margin(Edge::Top, spine_inset);
                            self.nav_window.set_margin(Edge::Left, spine_inset);
                            self.nav_window.set_margin(Edge::Right, spine_inset);
                        }
                        DockEdge::Bottom => {
                            self.nav_window.set_anchor(Edge::Left, true);
                            self.nav_window.set_anchor(Edge::Right, true);
                            self.nav_window.set_anchor(Edge::Bottom, true);
                            self.nav_window.set_margin(Edge::Bottom, spine_inset);
                            self.nav_window.set_margin(Edge::Left, spine_inset);
                            self.nav_window.set_margin(Edge::Right, spine_inset);
                        }
                    }
                    self.nav_window.auto_exclusive_zone_enable();
                }

                if remap_for_layout_change && self.nav_window.is_visible() {
                    self.defer_remap_island(0, &self.nav_window, remap_id);
                }
            }
        }
    }

    /// Recompute `apps_window` and `telemetry_window` margins relative to `nav_window` and `end_window`.
    pub fn sync_dynamic_offsets(&self) {
        if !self.active_style.get().is_floating() || !gtk4_layer_shell::is_supported() {
            return;
        }
        let edge = self.active_edge.get();
        let horizontal = edge.is_horizontal();
        let inset = self.active_inset.get();
        let gap = self.active_island_gap.get();

        let (start_edge, end_edge) = match edge {
            DockEdge::Left | DockEdge::Right => (Edge::Top, Edge::Bottom),
            DockEdge::Top | DockEdge::Bottom => (Edge::Left, Edge::Right),
        };

        let nav_ext = self.measure_island_main_extent(&self.nav_window, &self.nav_island, horizontal);
        let apps_offset = inset + nav_ext + gap;
        if self.last_apps_offset.get() != apps_offset {
            self.last_apps_offset.set(apps_offset);
            self.apps_window.set_margin(start_edge, apps_offset);
        }

        let end_ext = self.measure_island_main_extent(&self.end_window, &self.end_island, horizontal);
        let tele_offset = inset + end_ext + gap;
        if self.last_telemetry_offset.get() != tele_offset {
            self.last_telemetry_offset.set(tele_offset);
            self.telemetry_window.set_margin(end_edge, tele_offset);
        }
    }

    /// Synchronize visibility of all 5 island windows with `rail_visible`, `stage_suspended`,
    /// `active_style`, and elastic content flags (`has_running_apps`, `has_telemetry_or_tray`).
    pub fn sync_visibility(&self) {
        let vis = self.rail_visible.get() && !self.stage_suspended.get();
        if !vis {
            for (idx, win) in self.all_windows().into_iter().enumerate() {
                // Skip if the window is already retiring (opacity 0.0 via `BarToggle`'s deferred unmap).
                if win.is_visible() && win.opacity() > 0.01 {
                    self.defer_hide_island(idx, win);
                } else if !win.is_visible() && win.is_realized() && !win.is_mapped() {
                    let was_gl = crate::wayland_bridge::window_uses_gl_renderer(win);
                    WidgetExt::unrealize(win);
                    if was_gl {
                        crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                    }
                }
            }
            return;
        }

        match self.active_style.get() {
            RailStyle::FloatingIslands => {
                self.bump_hide_gen(0);
                self.nav_window.set_opacity(1.0);
                self.nav_window.set_can_target(true);
                if !self.nav_window.is_visible() {
                    self.nav_window.set_visible(true);
                }

                let show_apps = self.has_running_apps.get();
                if show_apps {
                    self.bump_hide_gen(1);
                    self.apps_window.set_opacity(1.0);
                    self.apps_window.set_can_target(true);
                    if !self.apps_window.is_visible() {
                        self.apps_window.set_visible(true);
                    }
                } else {
                    self.defer_hide_island(1, &self.apps_window);
                }

                self.bump_hide_gen(2);
                self.center_window.set_opacity(1.0);
                self.center_window.set_can_target(true);
                if !self.center_window.is_visible() {
                    self.center_window.set_visible(true);
                }

                let show_tele = self.has_telemetry_or_tray.get();
                if show_tele {
                    self.bump_hide_gen(3);
                    self.telemetry_window.set_opacity(1.0);
                    self.telemetry_window.set_can_target(true);
                    if !self.telemetry_window.is_visible() {
                        self.telemetry_window.set_visible(true);
                    }
                } else {
                    self.defer_hide_island(3, &self.telemetry_window);
                }

                self.bump_hide_gen(4);
                self.end_window.set_opacity(1.0);
                self.end_window.set_can_target(true);
                if !self.end_window.is_visible() {
                    self.end_window.set_visible(true);
                }
                self.sync_dynamic_offsets();
            }
            RailStyle::UnifiedSpine => {
                self.bump_hide_gen(0);
                self.nav_window.set_opacity(1.0);
                self.nav_window.set_can_target(true);
                if !self.nav_window.is_visible() {
                    self.nav_window.set_visible(true);
                }
                for (idx, secondary) in [
                    (1, &self.apps_window),
                    (2, &self.center_window),
                    (3, &self.telemetry_window),
                    (4, &self.end_window),
                ] {
                    self.defer_hide_island(idx, secondary);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_island_should_be_visible_guards_elastic_and_spine_modes() {
        for idx in 0..5 {
            assert!(!compute_island_should_be_visible(
                false,
                RailStyle::FloatingIslands,
                true,
                true,
                idx
            ));
            assert_eq!(
                compute_island_should_be_visible(true, RailStyle::UnifiedSpine, true, true, idx),
                idx == 0
            );
        }
        assert!(compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            false,
            false,
            0
        ));
        assert!(!compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            false,
            false,
            1
        ));
        assert!(compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            true,
            false,
            1
        ));
        assert!(compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            false,
            false,
            2
        ));
        assert!(!compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            false,
            false,
            3
        ));
        assert!(compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            false,
            true,
            3
        ));
        assert!(compute_island_should_be_visible(
            true,
            RailStyle::FloatingIslands,
            false,
            false,
            4
        ));
    }
}
