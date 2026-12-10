//! Surface 1: `Nyx Rail` (`namespace = "selandia-rail"`, `Layer::Top`, `auto_exclusive_zone_enable`).
//!
//! Architectural 4-way edge spine (`Left` / `Right` / `Top` / `Bottom`) aligned to the `1.25×` physical grid:
//! - Start Zone: Brand/Omni-Ray sigil trigger + Niri Workspace & 2D Column Pips strip + Live Running Applications Bar (`.nyx-app-dock-btn`)
//! - Center Zone: Tabular Clock (stacked `HH` / `MM` / `周二` when vertical vs single-line `16:12 · 周二` when horizontal) + Activity Capsule + Pulsing `.nyx-record-pill`
//! - End Zone: Grouped 4-pod architecture — Live Telemetry Pod (CPU / GPU / MEM / NET with click-to-toggle & right-click Studio), Native SNI System Tray Pod, Quick Controls Pod (Volume, Net, BT, Perf, Notifications), and System Actions Pod (AI Drawer, Quick Deck, Power).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::{CornerProfile, tr};
use selandia_ipc::{
    DockEdge, MediaCommand, PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
use selandia_sys::{
    DesktopAppEntry, MprisPlaybackStatus, NiriWindow, NiriWorkspace, SniItemSnapshot,
    SniItemStatus, SniScrollOrientation, SystemTelemetrySnapshot, TrayMenuNode, TrayMenuToggleType,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{
    OmniMode, ShellModel, UiEvent, local_clock_parts, month_en_short, resolve_brand_svg_path,
    weekday_short,
};
use crate::surfaces::{
    clear_box_children, init_layer_window, notification_bell_icon_name, perf_mode_icon_name,
    resolve_first_available_icon,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MonitorKind {
    Cpu,
    Gpu,
    Mem,
    Net,
}

impl MonitorKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Mem => "MEM",
            Self::Net => "NET",
        }
    }

    fn studio_tab(self) -> StudioTab {
        match self {
            Self::Cpu | Self::Gpu | Self::Mem => StudioTab::PerformanceGaming,
            Self::Net => StudioTab::NetworkRemote,
        }
    }
}

#[derive(Clone)]
struct MonitorCell {
    kind: MonitorKind,
    btn: gtk4::Button,
    inner_box: gtk4::Box,
    val_label: gtk4::Label,
    alt_mode: Rc<Cell<bool>>,
}

pub struct NyxRailSurface {
    pub window: gtk4::ApplicationWindow,
    root_center: gtk4::CenterBox,
    start_box: gtk4::Box,
    brand_btn: gtk4::Button,
    workspaces_box: gtk4::Box,
    running_apps_box: gtk4::Box,
    center_box: gtk4::Box,
    clock_btn: gtk4::Button,
    clock_box: gtk4::Box,
    clock_hh_label: gtk4::Label,
    clock_mm_label: gtk4::Label,
    clock_day_label: gtk4::Label,
    clock_inline_label: gtk4::Label,
    record_pill_btn: gtk4::Button,
    activity_capsule: gtk4::Box,
    mpris_btn: gtk4::Button,
    perf_mode_badge: gtk4::Label,
    awake_dot: gtk4::Image,
    end_box: gtk4::Box,
    telemetry_pod: gtk4::Box,
    monitor_cells: [MonitorCell; 4],
    latest_telemetry: Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    tray_box: gtk4::Box,
    tray_buttons: Rc<RefCell<HashMap<String, gtk4::Button>>>,
    active_popover: Rc<RefCell<Option<gtk4::Popover>>>,
    controls_pod: gtk4::Box,
    actions_pod: gtk4::Box,
    vol_icon: gtk4::Image,
    net_btn: gtk4::Button,
    net_icon: gtk4::Image,
    bt_btn: gtk4::Button,
    bt_icon: gtk4::Image,
    perf_btn: gtk4::Button,
    perf_icon: gtk4::Image,
    notif_btn: gtk4::Button,
    notif_box: gtk4::Box,
    notif_badge_label: gtk4::Label,
    notif_icon: gtk4::Image,
    ai_btn: gtk4::Button,
    deck_btn: gtk4::Button,
    power_btn: gtk4::Button,
    current_edge: Rc<Cell<DockEdge>>,
    locale: Rc<Cell<UiLocale>>,
    applied_geometry: Rc<Cell<Option<(DockEdge, i32, i32)>>>,
    geometry_timer: Rc<RefCell<Option<glib::SourceId>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl NyxRailSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let edge = model.snapshot.rail_edge;

        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "Selandia Nyx 边栏", "Selandia Nyx Rail")));
        init_layer_window(&window, "selandia-rail", Layer::Top, KeyboardMode::None);
        if gtk4_layer_shell::is_supported() {
            window.auto_exclusive_zone_enable();
        }

        let current_edge = Rc::new(Cell::new(edge));
        let locale = Rc::new(Cell::new(loc));
        let tray_buttons: Rc<RefCell<HashMap<String, gtk4::Button>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let active_popover: Rc<RefCell<Option<gtk4::Popover>>> = Rc::new(RefCell::new(None));

        let root_center = gtk4::CenterBox::new();
        root_center.set_orientation(gtk4::Orientation::Vertical);
        root_center.add_css_class("nyx-rail");

        let start_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        start_box.set_halign(gtk4::Align::Center);
        start_box.set_valign(gtk4::Align::Center);

        let center_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        center_box.set_halign(gtk4::Align::Center);
        center_box.set_valign(gtk4::Align::Center);

        let end_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        end_box.set_halign(gtk4::Align::Center);
        end_box.set_valign(gtk4::Align::Center);

        // ---------------------------------------------------------------------
        // 1. Start Zone: Brand/Omni-Ray Trigger + Workspaces + Running Apps Bar
        // ---------------------------------------------------------------------
        let brand_btn = gtk4::Button::new();
        brand_btn.add_css_class("nyx-icon-btn");
        brand_btn.set_cursor_from_name(Some("pointer"));
        brand_btn.set_size_request(34, 34);

        if let Some(svg_path) = resolve_brand_svg_path() {
            let pic = gtk4::Picture::for_filename(&svg_path);
            pic.set_content_fit(gtk4::ContentFit::Contain);
            pic.set_size_request(20, 20);
            brand_btn.set_child(Some(&pic));
        } else {
            let lbl = gtk4::Label::new(Some("01"));
            lbl.add_css_class("nyx-tabular");
            brand_btn.set_child(Some(&lbl));
        }

        {
            let tx = ui_tx.clone();
            brand_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::OpenOmni(OmniMode::Apps));
            });
        }
        {
            let tx = ui_tx.clone();
            let right_click = gtk4::GestureClick::new();
            right_click.set_button(3);
            right_click.connect_released(move |_, _, _, _| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                    action: SurfaceAction::Open,
                });
            });
            brand_btn.add_controller(right_click);
        }
        {
            let tx = ui_tx.clone();
            let mid_click = gtk4::GestureClick::new();
            mid_click.set_button(2);
            mid_click.connect_released(move |_, _, _, _| {
                let _ = tx.send(UiEvent::BarToggle);
            });
            brand_btn.add_controller(mid_click);
        }
        start_box.append(&brand_btn);

        let start_divider = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        start_divider.add_css_class("nyx-rail-divider");
        start_divider.set_halign(gtk4::Align::Center);
        start_divider.set_valign(gtk4::Align::Center);
        start_box.append(&start_divider);

        let workspaces_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        workspaces_box.set_halign(gtk4::Align::Center);
        workspaces_box.set_valign(gtk4::Align::Center);
        {
            let tx = ui_tx.clone();
            let last_scroll = Rc::new(Cell::new(Instant::now() - Duration::from_secs(1)));
            let scroll =
                gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
            scroll.connect_scroll(move |_, dx, dy| {
                let primary = if dy.abs() >= dx.abs() { dy } else { dx };
                if primary.abs() < 0.05 {
                    return glib::Propagation::Proceed;
                }
                let now = Instant::now();
                if now.duration_since(last_scroll.get()) >= Duration::from_millis(110) {
                    last_scroll.set(now);
                    let dir = if primary > 0.0 { 1 } else { -1 };
                    let _ = tx.send(UiEvent::StepWorkspace(dir));
                }
                glib::Propagation::Stop
            });
            workspaces_box.add_controller(scroll);
        }
        start_box.append(&workspaces_box);

        let running_apps_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        running_apps_box.set_halign(gtk4::Align::Center);
        running_apps_box.set_valign(gtk4::Align::Center);
        running_apps_box.set_visible(false);
        start_box.append(&running_apps_box);

        // ---------------------------------------------------------------------
        // 2. Center Zone: Stacked/Single-Line Clock + Record Pill + Activity Capsule
        // ---------------------------------------------------------------------
        let clock_btn = gtk4::Button::new();
        clock_btn.add_css_class("nyx-icon-btn");
        clock_btn.set_cursor_from_name(Some("pointer"));

        let clock_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        clock_box.set_halign(gtk4::Align::Center);
        clock_box.set_valign(gtk4::Align::Center);

        let clock_hh_label = gtk4::Label::new(Some("09"));
        clock_hh_label.add_css_class("nyx-clock");
        let clock_mm_label = gtk4::Label::new(Some("42"));
        clock_mm_label.add_css_class("nyx-clock");
        clock_mm_label.add_css_class("nyx-caption");
        let clock_day_label = gtk4::Label::new(Some(weekday_short(1, loc)));
        clock_day_label.add_css_class("nyx-overline");

        let clock_inline_label =
            gtk4::Label::new(Some(&format!("09:42 · {}", weekday_short(1, loc))));
        clock_inline_label.add_css_class("nyx-clock");
        clock_inline_label.set_visible(false);

        clock_box.append(&clock_hh_label);
        clock_box.append(&clock_mm_label);
        clock_box.append(&clock_day_label);
        clock_box.append(&clock_inline_label);
        clock_btn.set_child(Some(&clock_box));
        {
            let tx = ui_tx.clone();
            clock_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        center_box.append(&clock_btn);

        // Pulsing `.nyx-record-pill` indicator when `gpu-screen-recorder` is active
        let record_pill_btn =
            gtk4::Button::with_label(tr(loc, "● 录制", "● REC"));
        record_pill_btn.add_css_class("nyx-record-pill");
        record_pill_btn.set_cursor_from_name(Some("pointer"));
        record_pill_btn.set_visible(false);
        {
            let tx = ui_tx.clone();
            record_pill_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleScreenRecord);
            });
        }
        center_box.append(&record_pill_btn);

        let activity_capsule = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        activity_capsule.add_css_class("nyx-rail-capsule");
        activity_capsule.set_halign(gtk4::Align::Center);
        activity_capsule.set_valign(gtk4::Align::Center);

        let mpris_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        mpris_btn.add_css_class("nyx-icon-btn");
        mpris_btn.set_visible(false);
        {
            let tx = ui_tx.clone();
            mpris_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
            });
        }

        let perf_mode_badge = gtk4::Label::new(Some(PerfMode::Balanced.label(loc)));
        perf_mode_badge.add_css_class("nyx-overline");
        perf_mode_badge.set_visible(false);

        let awake_dot = gtk4::Image::from_icon_name("weather-clear-symbolic");
        awake_dot.set_pixel_size(14);
        awake_dot.set_visible(false);

        activity_capsule.append(&mpris_btn);
        activity_capsule.append(&perf_mode_badge);
        activity_capsule.append(&awake_dot);
        activity_capsule.set_visible(false);
        center_box.append(&activity_capsule);

        // ---------------------------------------------------------------------
        // 3. End Zone: 4-Pod Architecture (Telemetry -> Tray -> Quick Controls -> Actions)
        // ---------------------------------------------------------------------
        let latest_telemetry: Rc<RefCell<Option<SystemTelemetrySnapshot>>> =
            Rc::new(RefCell::new(model.telemetry.clone()));

        let telemetry_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        telemetry_pod.add_css_class("nyx-telemetry-pod");
        telemetry_pod.set_halign(gtk4::Align::Center);
        telemetry_pod.set_valign(gtk4::Align::Center);

        let cpu_cell = build_monitor_cell(
            MonitorKind::Cpu,
            &latest_telemetry,
            &current_edge,
            &locale,
            &ui_tx,
        );
        let gpu_cell = build_monitor_cell(
            MonitorKind::Gpu,
            &latest_telemetry,
            &current_edge,
            &locale,
            &ui_tx,
        );
        let mem_cell = build_monitor_cell(
            MonitorKind::Mem,
            &latest_telemetry,
            &current_edge,
            &locale,
            &ui_tx,
        );
        let net_cell = build_monitor_cell(
            MonitorKind::Net,
            &latest_telemetry,
            &current_edge,
            &locale,
            &ui_tx,
        );

        telemetry_pod.append(&cpu_cell.btn);
        telemetry_pod.append(&gpu_cell.btn);
        telemetry_pod.append(&mem_cell.btn);
        telemetry_pod.append(&net_cell.btn);
        end_box.append(&telemetry_pod);

        let monitor_cells = [cpu_cell, gpu_cell, mem_cell, net_cell];

        let tray_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        tray_box.add_css_class("nyx-tray-pod");
        tray_box.set_halign(gtk4::Align::Center);
        tray_box.set_valign(gtk4::Align::Center);
        tray_box.set_visible(false);
        end_box.append(&tray_box);

        let controls_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        controls_pod.add_css_class("nyx-controls-pod");
        controls_pod.set_halign(gtk4::Align::Center);
        controls_pod.set_valign(gtk4::Align::Center);

        // Volume button
        let vol_btn = gtk4::Button::new();
        vol_btn.add_css_class("nyx-icon-btn");
        vol_btn.set_cursor_from_name(Some("pointer"));
        let vol_icon = gtk4::Image::from_icon_name("audio-volume-high-symbolic");
        vol_icon.set_pixel_size(16);
        vol_btn.set_child(Some(&vol_icon));
        {
            let tx = ui_tx.clone();
            vol_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        {
            let tx = ui_tx.clone();
            let mid = gtk4::GestureClick::new();
            mid.set_button(2);
            mid.connect_released(move |_, _, _, _| {
                let _ = tx.send(UiEvent::ToggleMute);
            });
            vol_btn.add_controller(mid);
        }
        {
            let tx = ui_tx.clone();
            let scroll =
                gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
            scroll.connect_scroll(move |_, _dx, dy| {
                if dy.abs() < 0.05 {
                    return glib::Propagation::Proceed;
                }
                let delta = if dy < 0.0 { 5 } else { -5 };
                let _ = tx.send(UiEvent::StepVolume(delta));
                glib::Propagation::Stop
            });
            vol_btn.add_controller(scroll);
        }
        controls_pod.append(&vol_btn);

        // Network status button (avoids breeze-dark 16px `network-wired-symbolic` -> `network-vpn` shield symlink)
        let net_btn = gtk4::Button::new();
        net_btn.add_css_class("nyx-icon-btn");
        net_btn.set_cursor_from_name(Some("pointer"));
        let net_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
            "network-wired-activated-symbolic",
            "network-wireless-signal-excellent-symbolic",
            "network-wireless-symbolic",
        ]));
        net_icon.set_pixel_size(16);
        net_btn.set_child(Some(&net_icon));
        {
            let tx = ui_tx.clone();
            net_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        controls_pod.append(&net_btn);

        // Dedicated Bluetooth status button
        let bt_btn = gtk4::Button::new();
        bt_btn.add_css_class("nyx-icon-btn");
        bt_btn.set_cursor_from_name(Some("pointer"));
        let bt_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
            "network-bluetooth-symbolic",
            "network-bluetooth-activated-symbolic",
            "bluetooth-active-symbolic",
        ]));
        bt_icon.set_pixel_size(15);
        bt_btn.set_child(Some(&bt_icon));
        {
            let tx = ui_tx.clone();
            bt_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        controls_pod.append(&bt_btn);

        // Perf mode quick cycle button (symbolic icon: leaf / gauge / rocket / gamepad)
        let perf_btn = gtk4::Button::new();
        perf_btn.add_css_class("nyx-icon-btn");
        perf_btn.set_cursor_from_name(Some("pointer"));
        let perf_icon = gtk4::Image::from_icon_name(perf_mode_icon_name(model.snapshot.perf_mode));
        perf_icon.set_pixel_size(16);
        perf_btn.set_child(Some(&perf_icon));
        {
            let tx = ui_tx.clone();
            perf_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CyclePerfMode);
            });
        }
        controls_pod.append(&perf_btn);

        // Notification Bell + Unread counter badge
        let notif_btn = gtk4::Button::new();
        notif_btn.add_css_class("nyx-icon-btn");
        notif_btn.set_cursor_from_name(Some("pointer"));
        let notif_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        notif_box.set_halign(gtk4::Align::Center);
        notif_box.set_valign(gtk4::Align::Center);
        let notif_icon = gtk4::Image::from_icon_name(notification_bell_icon_name(false));
        notif_icon.set_pixel_size(15);
        let notif_badge_label = gtk4::Label::new(Some("0"));
        notif_badge_label.add_css_class("nyx-badge-unread");
        notif_badge_label.add_css_class("nyx-tabular");
        notif_badge_label.set_visible(false);
        notif_box.append(&notif_icon);
        notif_box.append(&notif_badge_label);
        notif_btn.set_child(Some(&notif_box));
        {
            let tx = ui_tx.clone();
            notif_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Notifications,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        {
            let tx = ui_tx.clone();
            let mid = gtk4::GestureClick::new();
            mid.set_button(2);
            mid.connect_released(move |_, _, _, _| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
            notif_btn.add_controller(mid);
        }
        controls_pod.append(&notif_btn);
        end_box.append(&controls_pod);

        let actions_pod = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        actions_pod.add_css_class("nyx-actions-pod");
        actions_pod.set_halign(gtk4::Align::Center);
        actions_pod.set_valign(gtk4::Align::Center);

        // Native AI Assistant Drawer trigger (`Mod+A`)
        let ai_btn = gtk4::Button::from_icon_name("starred-symbolic");
        ai_btn.add_css_class("nyx-icon-btn");
        ai_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            ai_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        actions_pod.append(&ai_btn);

        // Quick Control Deck trigger
        let deck_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        deck_btn.add_css_class("nyx-icon-btn");
        deck_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            deck_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        actions_pod.append(&deck_btn);

        // Power overlay button
        let power_btn = gtk4::Button::from_icon_name("system-shutdown-symbolic");
        power_btn.add_css_class("nyx-icon-btn");
        power_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            power_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        actions_pod.append(&power_btn);
        end_box.append(&actions_pod);

        root_center.set_start_widget(Some(&start_box));
        root_center.set_center_widget(Some(&center_box));
        root_center.set_end_widget(Some(&end_box));
        window.set_child(Some(&root_center));

        let mut surface = Self {
            window,
            root_center,
            start_box,
            brand_btn,
            workspaces_box,
            running_apps_box,
            center_box,
            clock_btn,
            clock_box,
            clock_hh_label,
            clock_mm_label,
            clock_day_label,
            clock_inline_label,
            record_pill_btn,
            activity_capsule,
            mpris_btn,
            perf_mode_badge,
            awake_dot,
            end_box,
            telemetry_pod,
            monitor_cells,
            latest_telemetry,
            tray_box,
            tray_buttons,
            active_popover,
            controls_pod,
            actions_pod,
            vol_icon,
            net_btn,
            net_icon,
            bt_btn,
            bt_icon,
            perf_btn,
            perf_icon,
            notif_btn,
            notif_box,
            notif_badge_label,
            notif_icon,
            ai_btn,
            deck_btn,
            power_btn,
            current_edge,
            locale,
            applied_geometry: Rc::new(Cell::new(None)),
            geometry_timer: Rc::new(RefCell::new(None)),
            ui_tx,
        };

        surface.apply_geometry_and_edge(model, false);
        surface.refresh_clock();
        surface.sync_from_model(model);
        surface
    }

    /// Re-apply `DockEdge` orientation, `auto_exclusive_zone_enable()`, sub-widget orientation flip,
    /// and unmap/remap when `DockEdge` changes so Niri immediately re-allocates `3072×44` vs `48×1728`.
    pub fn apply_geometry_and_edge(&mut self, model: &ShellModel, debounce: bool) {
        let edge = model.snapshot.rail_edge;
        let rail_w = i32::from(model.theme.geometry.rail_width_px);
        let is_soft_island = model.theme.corner_profile == CornerProfile::SoftTactile;
        let inset = if is_soft_island { 8 } else { 0 };

        if let Some(prev) = self.geometry_timer.borrow_mut().take() {
            prev.remove();
        }

        let prev_applied = self.applied_geometry.get();
        if prev_applied == Some((edge, rail_w, inset)) {
            return;
        }
        let edge_changed = prev_applied.is_some_and(|(old_edge, _, _)| old_edge != edge);

        // Whenever `DockEdge` itself changes, NEVER debounce: reflow & remap immediately!
        if !debounce || edge_changed {
            self.applied_geometry.set(Some((edge, rail_w, inset)));
            self.current_edge.set(edge);
            commit_rail_geometry(
                &self.window,
                &self.root_center,
                &self.start_box,
                &self.workspaces_box,
                &self.running_apps_box,
                &self.center_box,
                &self.clock_box,
                &self.clock_hh_label,
                &self.clock_mm_label,
                &self.clock_day_label,
                &self.clock_inline_label,
                &self.activity_capsule,
                &self.telemetry_pod,
                &self.monitor_cells,
                &self.tray_box,
                &self.controls_pod,
                &self.actions_pod,
                &self.notif_box,
                &self.end_box,
                edge,
                rail_w,
                inset,
                edge_changed,
            );
            self.refresh_clock();
            self.refresh_monitor_cells();
            return;
        }

        let applied_ref = Rc::clone(&self.applied_geometry);
        let cur_edge_ref = Rc::clone(&self.current_edge);
        let timer_slot = Rc::clone(&self.geometry_timer);
        let win = self.window.clone();
        let root_c = self.root_center.clone();
        let start_b = self.start_box.clone();
        let ws_b = self.workspaces_box.clone();
        let apps_b = self.running_apps_box.clone();
        let center_b = self.center_box.clone();
        let clock_b = self.clock_box.clone();
        let hh_l = self.clock_hh_label.clone();
        let mm_l = self.clock_mm_label.clone();
        let day_l = self.clock_day_label.clone();
        let inl_l = self.clock_inline_label.clone();
        let act_c = self.activity_capsule.clone();
        let tele_p = self.telemetry_pod.clone();
        let cells_c = self.monitor_cells.clone();
        let tray_b = self.tray_box.clone();
        let ctrl_p = self.controls_pod.clone();
        let act_p = self.actions_pod.clone();
        let notif_b = self.notif_box.clone();
        let end_b = self.end_box.clone();

        let src = glib::timeout_add_local(Duration::from_millis(25), move || {
            *timer_slot.borrow_mut() = None;
            let prev = applied_ref.get();
            if prev != Some((edge, rail_w, inset)) {
                let did_change_edge = prev.is_some_and(|(old_e, _, _)| old_e != edge);
                applied_ref.set(Some((edge, rail_w, inset)));
                cur_edge_ref.set(edge);
                commit_rail_geometry(
                    &win,
                    &root_c,
                    &start_b,
                    &ws_b,
                    &apps_b,
                    &center_b,
                    &clock_b,
                    &hh_l,
                    &mm_l,
                    &day_l,
                    &inl_l,
                    &act_c,
                    &tele_p,
                    &cells_c,
                    &tray_b,
                    &ctrl_p,
                    &act_p,
                    &notif_b,
                    &end_b,
                    edge,
                    rail_w,
                    inset,
                    did_change_edge,
                );
            }
            glib::ControlFlow::Break
        });
        *self.geometry_timer.borrow_mut() = Some(src);
    }

    /// Refresh tabular clock (`16\n12\n周二` vertical vs `16:12 · 周二` horizontal).
    pub fn root_orientation(&self) -> gtk4::Orientation {
        self.root_center.orientation()
    }

    pub fn is_inline_clock_visible(&self) -> bool {
        self.clock_inline_label.property::<bool>("visible")
            && !self.clock_hh_label.property::<bool>("visible")
    }

    pub fn has_edge_class(&self, edge: DockEdge) -> bool {
        self.root_center.has_css_class(edge.css_class())
    }

    pub fn refresh_clock(&self) {
        let loc = self.locale.get();
        let horizontal = self.current_edge.get().is_horizontal();
        let (_y, m, d, dow, hh, mm) = local_clock_parts();
        let wd = weekday_short(dow, loc);

        self.clock_hh_label.set_text(&format!("{hh:02}"));
        self.clock_mm_label.set_text(&format!("{mm:02}"));
        self.clock_day_label.set_text(wd);
        self.clock_inline_label
            .set_text(&format!("{hh:02}:{mm:02} · {wd}"));

        self.clock_hh_label.set_visible(!horizontal);
        self.clock_mm_label.set_visible(!horizontal);
        self.clock_day_label.set_visible(!horizontal);
        self.clock_inline_label.set_visible(horizontal);

        let date_tip = match loc {
            UiLocale::ZhCn => format!("{m:02}月{d:02}日 · {wd}"),
            UiLocale::EnUs => format!("{wd}, {} {d:02}", month_en_short(m)),
        };
        self.clock_day_label.set_tooltip_text(Some(&date_tip));
        self.clock_inline_label.set_tooltip_text(Some(&date_tip));
    }

    /// Fast `O(1)` update of the notification unread counter & DND icon during high-rate D-Bus bursts.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        self.notif_icon
            .set_icon_name(Some(notification_bell_icon_name(dnd_enabled)));
        if unread > 0 {
            let txt = if unread > 99 {
                "99+".to_string()
            } else {
                unread.to_string()
            };
            self.notif_badge_label.set_text(&txt);
            self.notif_badge_label.set_visible(true);
        } else {
            self.notif_badge_label.set_visible(false);
        }
    }

    /// Synchronize workspaces, running apps dock, SNI tray, recording pill, and localized tooltips from `model`.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "Selandia Nyx 边栏", "Selandia Nyx Rail")));

        // Localized static tooltips
        self.brand_btn.set_tooltip_text(Some(tr(
            loc,
            "打开 Omni-Ray (Mod+Space) · 右键打开 Studio 设置",
            "Open Omni-Ray (Mod+Space) · Right-click for Studio",
        )));
        self.clock_btn.set_tooltip_text(Some(tr(
            loc,
            "通知与日历抽屉 (Mod+N)",
            "Notifications & Calendar (Mod+N)",
        )));
        self.awake_dot.set_tooltip_text(Some(tr(
            loc,
            "常亮防休眠已开启",
            "Stay Awake Enabled",
        )));
        self.net_btn.set_tooltip_text(Some(tr(
            loc,
            "网络状态 · 点击打开快捷控制舱",
            "Network Status · Click for Quick Deck",
        )));
        self.bt_btn.set_tooltip_text(Some(tr(
            loc,
            "蓝牙状态 · 点击打开快捷控制舱",
            "Bluetooth Status · Click for Quick Deck",
        )));
        self.perf_btn.set_tooltip_text(Some(tr(
            loc,
            "性能档位切换 (Mod+Ctrl+P)",
            "Cycle Performance Mode (Mod+Ctrl+P)",
        )));
        self.notif_btn.set_tooltip_text(Some(tr(
            loc,
            "通知中心 (Mod+N) · 中键切换勿扰",
            "Notification Center (Mod+N) · Middle-click DND",
        )));
        self.ai_btn.set_tooltip_text(Some(tr(
            loc,
            "AI 智能助手 (Mod+A)",
            "AI Assistant (Mod+A)",
        )));
        self.deck_btn.set_tooltip_text(Some(tr(
            loc,
            "快捷控制舱",
            "Quick Control Deck",
        )));
        self.power_btn.set_tooltip_text(Some(tr(
            loc,
            "电源控制面板 (Ctrl+Alt+Delete)",
            "Power Menu (Ctrl+Alt+Delete)",
        )));

        self.refresh_clock();
        self.rebuild_workspaces(model);
        self.rebuild_running_apps(model);
        self.rebuild_tray(model);
        self.sync_recording_pill(model);

        // Volume icon
        let vol_icon_name =
            if model.snapshot.audio_muted || model.snapshot.audio_volume_percent == 0 {
                "audio-volume-muted-symbolic"
            } else if model.snapshot.audio_volume_percent < 35 {
                "audio-volume-low-symbolic"
            } else if model.snapshot.audio_volume_percent < 75 {
                "audio-volume-medium-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
        self.vol_icon.set_icon_name(Some(vol_icon_name));
        let vol_tip = match loc {
            UiLocale::ZhCn => format!(
                "音量 {}%{} · 滚轮调节 · 中键静音",
                model.snapshot.audio_volume_percent,
                if model.snapshot.audio_muted {
                    "（静音）"
                } else {
                    ""
                }
            ),
            UiLocale::EnUs => format!(
                "Volume {}%{} · Scroll to adjust · Middle-click mute",
                model.snapshot.audio_volume_percent,
                if model.snapshot.audio_muted {
                    " (Muted)"
                } else {
                    ""
                }
            ),
        };
        self.vol_icon.set_tooltip_text(Some(&vol_tip));

        // Network icon (explicitly uses `network-wired-activated-symbolic` so breeze-dark 16px never loads its `network-vpn` shield symlink)
        let (net_candidates, net_tip): (&[&str], String) = match &model.network_status {
            Some(st) if !st.connected => (
                &[
                    "network-offline-symbolic",
                    "network-wired-unavailable-symbolic",
                ],
                tr(
                    loc,
                    "网络未连接 · 点击打开快捷控制舱",
                    "Network Disconnected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st) if st.primary_connection_type.contains("wireless") || st.primary_connection_type.contains("wifi") => (
                &[
                    "network-wireless-signal-excellent-symbolic",
                    "network-wireless-connected-100-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "Wi-Fi 已连接 · 点击打开快捷控制舱",
                    "Wi-Fi Connected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st) if st.primary_connection_type.contains("ethernet") => (
                &[
                    "network-wired-activated-symbolic",
                    "network-wired",
                    "network-transmit-receive-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "有线网络已连接 · 点击打开快捷控制舱",
                    "Ethernet Connected · Click for Quick Deck",
                )
                .to_string(),
            ),
            Some(st) if st.wifi_enabled => (
                &[
                    "network-wireless-signal-excellent-symbolic",
                    "network-wireless-connected-100-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "无线网络就绪 · 点击打开快捷控制舱",
                    "Wi-Fi Ready · Click for Quick Deck",
                )
                .to_string(),
            ),
            _ => (
                &[
                    "network-wired-activated-symbolic",
                    "network-wired",
                    "network-transmit-receive-symbolic",
                    "network-wireless-symbolic",
                ],
                tr(
                    loc,
                    "有线网络 · 点击打开快捷控制舱",
                    "Wired Network · Click for Quick Deck",
                )
                .to_string(),
            ),
        };
        self.net_icon
            .set_icon_name(Some(resolve_first_available_icon(net_candidates)));
        self.net_btn.set_tooltip_text(Some(&net_tip));

        // Bluetooth icon & tooltip
        let bt_powered = model
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.powered);
        let bt_connected_count = model
            .bluetooth
            .devices
            .iter()
            .filter(|d| d.connected)
            .count();
        let (bt_candidates, bt_opacity, bt_tip): (&[&str], f64, String) =
            if bt_powered && bt_connected_count > 0 {
                (
                    &[
                        "network-bluetooth-activated-symbolic",
                        "network-bluetooth-symbolic",
                        "bluetooth-active-symbolic",
                    ],
                    1.0,
                    match loc {
                        UiLocale::ZhCn => {
                            format!("蓝牙已连接（{bt_connected_count} 台）· 点击打开快捷控制舱")
                        }
                        UiLocale::EnUs => {
                            format!("Bluetooth Connected ({bt_connected_count}) · Click for Quick Deck")
                        }
                    },
                )
            } else if bt_powered {
                (
                    &[
                        "network-bluetooth-symbolic",
                        "network-bluetooth-activated-symbolic",
                        "bluetooth-active-symbolic",
                    ],
                    0.92,
                    tr(
                        loc,
                        "蓝牙已开启 · 点击打开快捷控制舱",
                        "Bluetooth On · Click for Quick Deck",
                    )
                    .to_string(),
                )
            } else {
                (
                    &[
                        "network-bluetooth-inactive-symbolic",
                        "network-bluetooth-symbolic",
                        "bluetooth-disabled-symbolic",
                    ],
                    0.46,
                    tr(
                        loc,
                        "蓝牙已关闭 · 点击打开快捷控制舱",
                        "Bluetooth Off · Click for Quick Deck",
                    )
                    .to_string(),
                )
            };
        self.bt_icon
            .set_icon_name(Some(resolve_first_available_icon(bt_candidates)));
        self.bt_icon.set_opacity(bt_opacity);
        self.bt_btn.set_tooltip_text(Some(&bt_tip));

        // Perf mode symbolic icon & localized live tooltip (leaf / gauge / rocket / gamepad)
        self.perf_icon
            .set_icon_name(Some(perf_mode_icon_name(model.snapshot.perf_mode)));
        let perf_tip = match loc {
            UiLocale::ZhCn => format!(
                "性能档位：{}{} · 点击切换 (Mod+Ctrl+P)",
                model.snapshot.perf_mode.label(loc),
                if model.snapshot.perf_auto {
                    "（自动）"
                } else {
                    ""
                }
            ),
            UiLocale::EnUs => format!(
                "Performance: {}{} · Click to cycle (Mod+Ctrl+P)",
                model.snapshot.perf_mode.label(loc),
                if model.snapshot.perf_auto {
                    " (Auto)"
                } else {
                    ""
                }
            ),
        };
        self.perf_btn.set_tooltip_text(Some(&perf_tip));

        let mpris_playing = model
            .mpris
            .as_ref()
            .is_some_and(|t| t.status == MprisPlaybackStatus::Playing);
        self.mpris_btn.set_visible(mpris_playing);
        if let Some(ref track) = model.mpris {
            let mpris_tip = match loc {
                UiLocale::ZhCn => format!("{} — {}（点击播放或暂停）", track.title, track.artist),
                UiLocale::EnUs => {
                    format!("{} — {} (Click to play/pause)", track.title, track.artist)
                }
            };
            self.mpris_btn.set_tooltip_text(Some(&mpris_tip));
        }

        let show_perf_badge = matches!(
            model.snapshot.perf_mode,
            PerfMode::Performance | PerfMode::Gaming
        );
        self.perf_mode_badge
            .set_text(model.snapshot.perf_mode.label(loc));
        self.perf_mode_badge.set_visible(show_perf_badge);
        self.awake_dot.set_visible(model.snapshot.idle_inhibited);
        self.activity_capsule
            .set_visible(mpris_playing || show_perf_badge || model.snapshot.idle_inhibited);

        self.sync_notification_badge(
            model.snapshot.unread_notifications,
            model.snapshot.dnd_enabled,
        );

        self.sync_telemetry(model);
    }

    /// Fast `O(1)` update of the 4 live telemetry monitor cells (CPU / GPU / MEM / NET).
    pub fn sync_telemetry(&self, model: &ShellModel) {
        self.locale.set(model.locale());
        *self.latest_telemetry.borrow_mut() = model.telemetry.clone();
        self.refresh_monitor_cells();
    }

    fn refresh_monitor_cells(&self) {
        let tele = self.latest_telemetry.borrow();
        let horizontal = self.current_edge.get().is_horizontal();
        let loc = self.locale.get();
        for cell in &self.monitor_cells {
            render_monitor_cell(cell, tele.as_ref(), horizontal, loc);
        }
    }

    pub fn sync_recording_pill(&self, model: &ShellModel) {
        let loc = model.locale();
        if !model.snapshot.recording_active {
            self.record_pill_btn.set_visible(false);
            self.record_pill_btn.remove_css_class("pulsing");
            return;
        }
        let secs = model.recording_elapsed_ms / 1000;
        let mm = secs / 60;
        let ss = secs % 60;
        let horizontal = self.current_edge.get().is_horizontal();
        let label = if horizontal {
            match loc {
                UiLocale::ZhCn => format!("● 录制 {mm:02}:{ss:02}"),
                UiLocale::EnUs => format!("● REC {mm:02}:{ss:02}"),
            }
        } else {
            format!("● {mm:02}:{ss:02}")
        };
        self.record_pill_btn.set_label(&label);
        self.record_pill_btn.set_tooltip_text(Some(tr(
            loc,
            "正在硬件录屏 · 点击停止并保存 MP4",
            "Hardware screen recording active · Click to stop & save MP4",
        )));
        if secs.is_multiple_of(2) {
            self.record_pill_btn.add_css_class("pulsing");
        } else {
            self.record_pill_btn.remove_css_class("pulsing");
        }
        self.record_pill_btn.set_visible(true);
    }

    fn rebuild_workspaces(&self, model: &ShellModel) {
        clear_box_children(&self.workspaces_box);

        let fallback_workspaces: Vec<NiriWorkspace>;
        let list: &[NiriWorkspace] = if model.niri.workspaces.is_empty() {
            let active_id = model.snapshot.active_workspace_id.unwrap_or(1);
            fallback_workspaces = (1..=4_u64)
                .map(|i| NiriWorkspace {
                    id: i,
                    idx: i as u8,
                    name: None,
                    output: None,
                    is_urgent: false,
                    is_active: i == active_id,
                    is_focused: i == active_id,
                    active_window_id: None,
                })
                .collect();
            &fallback_workspaces
        } else {
            &model.niri.workspaces
        };

        let horizontal = self.current_edge.get().is_horizontal();

        for ws in list {
            let btn = gtk4::Button::new();
            btn.add_css_class("nyx-rail-workspace");
            btn.set_cursor_from_name(Some("pointer"));
            if ws.is_focused || ws.is_active {
                btn.add_css_class("active");
            } else if ws.active_window_id.is_some() {
                btn.add_css_class("occupied");
            }
            if ws.is_urgent {
                btn.add_css_class("urgent");
            }

            let pill_box = gtk4::Box::new(
                if horizontal {
                    gtk4::Orientation::Horizontal
                } else {
                    gtk4::Orientation::Vertical
                },
                3,
            );
            pill_box.set_halign(gtk4::Align::Center);
            pill_box.set_valign(gtk4::Align::Center);

            let num_lbl = gtk4::Label::new(Some(&format!("{:02}", ws.idx)));
            num_lbl.add_css_class("nyx-workspace-index");
            pill_box.append(&num_lbl);

            if ws.is_focused || ws.is_active {
                let pips = model.niri.workspace_column_pips(ws.id);
                let total_cols = pips.total_columns.clamp(1, 5);
                let focused_col = pips.focused_column.unwrap_or(1).clamp(1, total_cols);
                let pips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
                pips_row.set_halign(gtk4::Align::Center);
                pips_row.set_valign(gtk4::Align::Center);
                for col_i in 1..=total_cols {
                    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                    dot.add_css_class("nyx-column-pip");
                    if col_i == focused_col {
                        dot.add_css_class("active");
                    }
                    pips_row.append(&dot);
                }
                pill_box.append(&pips_row);
            }

            btn.set_child(Some(&pill_box));
            let ws_id = ws.id;
            let ws_idx = ws.idx;
            let connected = model.niri.connected;
            let tx = self.ui_tx.clone();
            btn.connect_clicked(move |_| {
                if connected {
                    let _ = tx.send(UiEvent::FocusWorkspaceId(ws_id));
                } else {
                    let _ = tx.send(UiEvent::FocusWorkspaceIndex(ws_idx));
                }
            });

            self.workspaces_box.append(&btn);
        }
    }

    /// Render live Running Applications Strip (`.nyx-app-dock-btn`) right after workspaces.
    fn rebuild_running_apps(&self, model: &ShellModel) {
        clear_box_children(&self.running_apps_box);
        if model.niri.windows.is_empty() {
            self.running_apps_box.set_visible(false);
            return;
        }
        self.running_apps_box.set_visible(true);

        let loc = model.locale();
        let mut sorted_wins: Vec<&NiriWindow> = model.niri.windows.values().collect();
        sorted_wins.sort_by(|a, b| {
            a.workspace_id
                .cmp(&b.workspace_id)
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut groups: Vec<(String, Vec<NiriWindow>)> = Vec::new();
        for win in sorted_wins {
            let group_key = win
                .app_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| format!("window-{}", win.id));
            if let Some((_, list)) = groups.iter_mut().find(|(k, _)| k == &group_key) {
                list.push(win.clone());
            } else {
                groups.push((group_key, vec![win.clone()]));
            }
        }

        for (_key, wins) in groups.into_iter().take(12) {
            let any_focused = wins.iter().any(|w| w.is_focused);
            let primary_win = wins
                .iter()
                .find(|w| w.is_focused)
                .unwrap_or(&wins[0]);
            let app_entry = primary_win
                .app_id
                .as_deref()
                .and_then(|aid| match_desktop_app(aid, &model.desktop_apps));

            let btn = gtk4::Button::new();
            btn.add_css_class("nyx-app-dock-btn");
            btn.set_cursor_from_name(Some("pointer"));
            if any_focused {
                btn.add_css_class("focused");
            }

            let content = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            content.set_halign(gtk4::Align::Center);
            content.set_valign(gtk4::Align::Center);

            let img = build_app_dock_icon(app_entry, primary_win.app_id.as_deref());
            img.set_pixel_size(18);
            content.append(&img);

            let pips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
            pips_row.set_halign(gtk4::Align::Center);
            for w in wins.iter().take(4) {
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("nyx-column-pip");
                if w.is_focused {
                    dot.add_css_class("active");
                }
                pips_row.append(&dot);
            }
            content.append(&pips_row);
            btn.set_child(Some(&content));

            let app_name = app_entry
                .map(|e| e.localized_name(loc.as_code()).to_string())
                .or_else(|| primary_win.app_id.clone())
                .unwrap_or_else(|| tr(loc, "运行中窗口", "Window").to_string());
            let title_str = primary_win
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(&app_name);
            let tip = if wins.len() > 1 {
                format!("{title_str} ({})", wins.len())
            } else {
                title_str.to_string()
            };
            btn.set_tooltip_text(Some(&tip));

            // Left-click: focus or cycle window in group
            let next_focus_id = if let Some(pos) = wins.iter().position(|w| w.is_focused) {
                wins[(pos + 1) % wins.len()].id
            } else {
                wins[0].id
            };
            let target_close_id = primary_win.id;

            {
                let tx = self.ui_tx.clone();
                btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::FocusWindow(next_focus_id));
                });
            }

            // Middle-click: close window
            {
                let tx = self.ui_tx.clone();
                let mid = gtk4::GestureClick::new();
                mid.set_button(2);
                mid.connect_released(move |_, _, _, _| {
                    let _ = tx.send(UiEvent::CloseWindow(target_close_id));
                });
                btn.add_controller(mid);
            }

            // Right-click: styled Popover (`聚焦窗口` / `关闭窗口`)
            {
                let tx = self.ui_tx.clone();
                let btn_ref = btn.clone();
                let pop_slot = Rc::clone(&self.active_popover);
                let wins_for_menu = wins.clone();
                let right = gtk4::GestureClick::new();
                right.set_button(3);
                right.connect_released(move |_, _, _, _| {
                    show_app_dock_context_popover(
                        &btn_ref,
                        &wins_for_menu,
                        target_close_id,
                        loc,
                        &pop_slot,
                        &tx,
                    );
                });
                btn.add_controller(right);
            }

            self.running_apps_box.append(&btn);
        }
    }

    /// Render live SNI System Tray icons (`.nyx-tray-pod` / `.nyx-tray-btn`).
    fn rebuild_tray(&self, model: &ShellModel) {
        clear_box_children(&self.tray_box);
        self.tray_buttons.borrow_mut().clear();

        if model.tray_items.is_empty() {
            self.tray_box.set_visible(false);
            return;
        }
        self.tray_box.set_visible(true);

        for item in &model.tray_items {
            if item.status == SniItemStatus::Passive {
                // Render Passive items subtly or normally so tray count matches visible controls
            }
            let btn = gtk4::Button::new();
            btn.add_css_class("nyx-tray-btn");
            btn.set_cursor_from_name(Some("pointer"));
            if item.status == SniItemStatus::NeedsAttention {
                btn.add_css_class("attention");
            }

            let child_widget = build_sni_tray_widget(item);
            btn.set_child(Some(&child_widget));

            let tip = item.effective_tooltip_text();
            if !tip.is_empty() {
                btn.set_tooltip_text(Some(&tip));
            }

            let reg_id = item.registered_id.clone();
            let menu_path = item.menu_path.clone();
            let item_is_menu = item.item_is_menu;

            // Left-click: Activate (or fetch menu when `ItemIsMenu` is true)
            {
                let tx = self.ui_tx.clone();
                let rid = reg_id.clone();
                let mp = menu_path.clone();
                btn.connect_clicked(move |_| {
                    if item_is_menu {
                        if let Some(ref path) = mp {
                            let _ = tx.send(UiEvent::TrayFetchMenu {
                                registered_id: rid.clone(),
                                menu_path: path.clone(),
                            });
                        } else {
                            let _ = tx.send(UiEvent::TrayContextMenu {
                                registered_id: rid.clone(),
                                x: 0,
                                y: 0,
                            });
                        }
                    } else {
                        let _ = tx.send(UiEvent::TrayActivate {
                            registered_id: rid.clone(),
                            x: 0,
                            y: 0,
                        });
                    }
                });
            }

            // Middle-click: SecondaryActivate
            {
                let tx = self.ui_tx.clone();
                let rid = reg_id.clone();
                let mid = gtk4::GestureClick::new();
                mid.set_button(2);
                mid.connect_released(move |_, _, _, _| {
                    let _ = tx.send(UiEvent::TraySecondaryActivate {
                        registered_id: rid.clone(),
                        x: 0,
                        y: 0,
                    });
                });
                btn.add_controller(mid);
            }

            // Right-click: DBusMenu fetch -> GTK4 Popover, or fallback `ContextMenu`
            {
                let tx = self.ui_tx.clone();
                let rid = reg_id.clone();
                let mp = menu_path;
                let right = gtk4::GestureClick::new();
                right.set_button(3);
                right.connect_released(move |_, _, _, _| {
                    if let Some(ref path) = mp {
                        let _ = tx.send(UiEvent::TrayFetchMenu {
                            registered_id: rid.clone(),
                            menu_path: path.clone(),
                        });
                    } else {
                        let _ = tx.send(UiEvent::TrayContextMenu {
                            registered_id: rid.clone(),
                            x: 0,
                            y: 0,
                        });
                    }
                });
                btn.add_controller(right);
            }

            // Scroll wheel -> `SniItemClient::scroll`
            {
                let tx = self.ui_tx.clone();
                let rid = reg_id.clone();
                let scroll =
                    gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
                scroll.connect_scroll(move |_, dx, dy| {
                    if dy.abs() >= 0.05 {
                        let delta = if dy > 0.0 { 1 } else { -1 };
                        let _ = tx.send(UiEvent::TrayScroll {
                            registered_id: rid.clone(),
                            delta,
                            orientation: SniScrollOrientation::Vertical,
                        });
                        return glib::Propagation::Stop;
                    }
                    if dx.abs() >= 0.05 {
                        let delta = if dx > 0.0 { 1 } else { -1 };
                        let _ = tx.send(UiEvent::TrayScroll {
                            registered_id: rid.clone(),
                            delta,
                            orientation: SniScrollOrientation::Horizontal,
                        });
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                });
                btn.add_controller(scroll);
            }

            self.tray_box.append(&btn);
            self.tray_buttons.borrow_mut().insert(reg_id, btn);
        }
    }

    /// Open a styled GTK4 `Popover` menu for a fetched `com.canonical.dbusmenu` tree.
    pub fn present_tray_menu(
        &self,
        registered_id: &str,
        menu_path: &str,
        root: &TrayMenuNode,
        locale: UiLocale,
    ) {
        let Some(anchor_btn) = self.tray_buttons.borrow().get(registered_id).cloned() else {
            return;
        };
        retire_existing_popover(&self.active_popover);

        let popover = gtk4::Popover::new();
        popover.set_has_arrow(true);
        popover.set_autohide(true);

        let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        menu_box.set_margin_top(6);
        menu_box.set_margin_bottom(6);
        menu_box.set_margin_start(6);
        menu_box.set_margin_end(6);

        let mut added = 0usize;
        append_dbusmenu_children(
            &menu_box,
            &root.children,
            registered_id,
            menu_path,
            &popover,
            &self.ui_tx,
            0,
            &mut added,
        );

        if added == 0 {
            let empty = gtk4::Label::new(Some(tr(locale, "暂无可用菜单项", "No menu items")));
            empty.add_css_class("nyx-caption");
            menu_box.append(&empty);
        }

        popover.set_child(Some(&menu_box));
        popover.set_parent(&anchor_btn);
        let slot_cleanup = Rc::clone(&self.active_popover);
        popover.connect_closed(move |pop| {
            let matches_self = slot_cleanup
                .borrow()
                .as_ref()
                .is_some_and(|cur| cur == pop);
            if matches_self {
                let _ = slot_cleanup.borrow_mut().take();
            }
            pop.unparent();
        });
        *self.active_popover.borrow_mut() = Some(popover.clone());
        popover.popup();
    }
}

fn retire_existing_popover(slot: &Rc<RefCell<Option<gtk4::Popover>>>) {
    if let Some(old) = slot.borrow_mut().take() {
        old.popdown();
        old.unparent();
    }
}

#[allow(clippy::too_many_arguments)]
fn append_dbusmenu_children(
    container: &gtk4::Box,
    nodes: &[TrayMenuNode],
    registered_id: &str,
    menu_path: &str,
    popover: &gtk4::Popover,
    tx: &UnboundedSender<UiEvent>,
    depth: usize,
    added: &mut usize,
) {
    if depth > 4 {
        return;
    }
    for node in nodes {
        if !node.visible {
            continue;
        }
        if node.is_separator {
            let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
            container.append(&sep);
            continue;
        }

        if node.has_submenu && !node.children.is_empty() {
            if !node.label.trim().is_empty() {
                let hdr = gtk4::Label::new(Some(node.label.trim()));
                hdr.add_css_class("nyx-overline");
                hdr.set_halign(gtk4::Align::Start);
                hdr.set_margin_start((depth * 10) as i32 + 4);
                hdr.set_margin_top(4);
                container.append(&hdr);
            }
            append_dbusmenu_children(
                container,
                &node.children,
                registered_id,
                menu_path,
                popover,
                tx,
                depth + 1,
                added,
            );
            continue;
        }

        if node.label.trim().is_empty() {
            continue;
        }

        let prefix = match (node.toggle_type, node.toggle_state) {
            (TrayMenuToggleType::Checkmark, Some(true)) => "✓ ",
            (TrayMenuToggleType::Checkmark, _) => "  ",
            (TrayMenuToggleType::Radio, Some(true)) => "● ",
            (TrayMenuToggleType::Radio, _) => "○ ",
            (TrayMenuToggleType::None, _) => "",
        };

        let row_btn = gtk4::Button::new();
        row_btn.add_css_class("nyx-action-btn");
        if node.disposition.as_deref() == Some("alert") {
            row_btn.add_css_class("destructive");
        }
        row_btn.set_sensitive(node.enabled);
        row_btn.set_margin_start((depth * 10) as i32);

        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        if let Some(ref ic) = node.icon_name {
            let img = gtk4::Image::from_icon_name(ic);
            img.set_pixel_size(14);
            hbox.append(&img);
        }
        let lbl = gtk4::Label::new(Some(&format!("{prefix}{}", node.label.trim())));
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_hexpand(true);
        hbox.append(&lbl);
        row_btn.set_child(Some(&hbox));

        let rid = registered_id.to_string();
        let mp = menu_path.to_string();
        let item_id = node.id;
        let pop_c = popover.clone();
        let tx_c = tx.clone();
        row_btn.connect_clicked(move |_| {
            pop_c.popdown();
            let _ = tx_c.send(UiEvent::TrayMenuClick {
                registered_id: rid.clone(),
                menu_path: mp.clone(),
                item_id,
            });
        });

        container.append(&row_btn);
        *added += 1;
    }
}

fn show_app_dock_context_popover(
    anchor_btn: &gtk4::Button,
    wins: &[NiriWindow],
    target_close_id: u64,
    locale: UiLocale,
    slot: &Rc<RefCell<Option<gtk4::Popover>>>,
    tx: &UnboundedSender<UiEvent>,
) {
    retire_existing_popover(slot);

    let popover = gtk4::Popover::new();
    popover.set_has_arrow(true);
    popover.set_autohide(true);

    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    if wins.len() > 1 {
        for w in wins.iter().take(6) {
            let title = w
                .title
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(w.app_id.as_deref())
                .unwrap_or(tr(locale, "窗口", "Window"));
            let wbtn = gtk4::Button::with_label(&format!(
                "{}{}",
                if w.is_focused { "● " } else { "○ " },
                title.chars().take(36).collect::<String>()
            ));
            wbtn.add_css_class("nyx-action-btn");
            let wid = w.id;
            let pop_c = popover.clone();
            let tx_c = tx.clone();
            wbtn.connect_clicked(move |_| {
                pop_c.popdown();
                let _ = tx_c.send(UiEvent::FocusWindow(wid));
            });
            vbox.append(&wbtn);
        }
        vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    }

    let focus_btn = gtk4::Button::with_label(tr(locale, "聚焦窗口", "Focus Window"));
    focus_btn.add_css_class("nyx-action-btn");
    {
        let pop_c = popover.clone();
        let tx_c = tx.clone();
        focus_btn.connect_clicked(move |_| {
            pop_c.popdown();
            let _ = tx_c.send(UiEvent::FocusWindow(target_close_id));
        });
    }
    vbox.append(&focus_btn);

    let close_btn = gtk4::Button::with_label(tr(locale, "关闭窗口", "Close Window"));
    close_btn.add_css_class("nyx-action-btn");
    close_btn.add_css_class("destructive");
    {
        let pop_c = popover.clone();
        let tx_c = tx.clone();
        close_btn.connect_clicked(move |_| {
            pop_c.popdown();
            let _ = tx_c.send(UiEvent::CloseWindow(target_close_id));
        });
    }
    vbox.append(&close_btn);

    popover.set_child(Some(&vbox));
    popover.set_parent(anchor_btn);
    let slot_cleanup = Rc::clone(slot);
    popover.connect_closed(move |pop| {
        let matches_self = slot_cleanup
            .borrow()
            .as_ref()
            .is_some_and(|cur| cur == pop);
        if matches_self {
            let _ = slot_cleanup.borrow_mut().take();
        }
        pop.unparent();
    });
    *slot.borrow_mut() = Some(popover.clone());
    popover.popup();
}

fn match_desktop_app<'a>(app_id: &str, apps: &'a [DesktopAppEntry]) -> Option<&'a DesktopAppEntry> {
    let norm = app_id.trim();
    if norm.is_empty() {
        return None;
    }
    let last_seg = norm.rsplit('.').next().unwrap_or(norm);

    apps.iter()
        .find(|a| {
            let stem = a
                .desktop_id
                .strip_suffix(".desktop")
                .unwrap_or(&a.desktop_id);
            stem.eq_ignore_ascii_case(norm)
                || a.startup_wm_class
                    .as_deref()
                    .is_some_and(|wm| wm.eq_ignore_ascii_case(norm))
        })
        .or_else(|| {
            apps.iter().find(|a| {
                let stem = a
                    .desktop_id
                    .strip_suffix(".desktop")
                    .unwrap_or(&a.desktop_id);
                stem.eq_ignore_ascii_case(last_seg)
                    || a.exec_argv
                        .first()
                        .and_then(|bin| Path::new(bin).file_name())
                        .and_then(|s| s.to_str())
                        .is_some_and(|b| b.eq_ignore_ascii_case(norm) || b.eq_ignore_ascii_case(last_seg))
            })
        })
}

fn build_app_dock_icon(app_entry: Option<&DesktopAppEntry>, app_id: Option<&str>) -> gtk4::Image {
    if let Some(entry) = app_entry
        && let Some(ref ic) = entry.icon
    {
        if Path::new(ic).is_file() {
            return gtk4::Image::from_file(ic);
        }
        return gtk4::Image::from_icon_name(ic);
    }
    if let Some(aid) = app_id
        && let Some(display) = gdk4::Display::default()
    {
        let theme = gtk4::IconTheme::for_display(&display);
        if theme.has_icon(aid) {
            return gtk4::Image::from_icon_name(aid);
        }
        let low = aid.to_ascii_lowercase();
        if theme.has_icon(&low) {
            return gtk4::Image::from_icon_name(&low);
        }
    }
    gtk4::Image::from_icon_name("application-x-executable-symbolic")
}

fn find_icon_in_theme_path(theme_dir: &Path, icon_name: &str) -> Option<PathBuf> {
    if !theme_dir.is_dir() || icon_name.is_empty() {
        return None;
    }
    for ext in ["svg", "png", "xpm"] {
        let direct = theme_dir.join(format!("{icon_name}.{ext}"));
        if direct.is_file() {
            return Some(direct);
        }
    }
    let Ok(entries) = std::fs::read_dir(theme_dir) else {
        return None;
    };
    for entry in entries.flatten().take(16) {
        let sub = entry.path();
        if sub.is_dir() {
            for ext in ["svg", "png"] {
                let candidate = sub.join(format!("{icon_name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            if let Ok(sub2) = std::fs::read_dir(&sub) {
                for e2 in sub2.flatten().take(16) {
                    let p2 = e2.path();
                    if p2.is_dir() {
                        for ext in ["svg", "png"] {
                            let candidate = p2.join(format!("{icon_name}.{ext}"));
                            if candidate.is_file() {
                                return Some(candidate);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn build_sni_tray_widget(item: &SniItemSnapshot) -> gtk4::Widget {
    // Support text-label tray items (e.g. Fcitx5 with `PreferTextIcon=True` exposing `"中"` / `"EN"`).
    if let Some(ref raw_label) = item.label {
        let short = raw_label.trim();
        if !short.is_empty() && short.chars().count() <= 3 && item.icon_name.trim().is_empty() {
            let lbl = gtk4::Label::new(Some(short));
            lbl.add_css_class("nyx-tabular");
            return lbl.upcast();
        }
    }
    let (img, pixel_size) = build_sni_tray_image(item);
    img.set_pixel_size(pixel_size);
    img.upcast()
}

fn sni_pixmap_has_visible_pixels(rgba8: &[u8]) -> bool {
    rgba8.as_chunks::<4>().0.iter().any(|px| px[3] > 8)
}

fn build_sni_tray_image(item: &SniItemSnapshot) -> (gtk4::Image, i32) {
    let preferred_name = if item.status == SniItemStatus::NeedsAttention {
        item.attention_icon_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.icon_name)
    } else {
        item.icon_name.as_str()
    }
    .trim();

    let is_fcitx = item.id.to_ascii_lowercase().contains("fcitx")
        || item.title.contains("输入法")
        || preferred_name.to_ascii_lowercase().contains("fcitx");

    if !preferred_name.is_empty() {
        let as_path = Path::new(preferred_name);
        if as_path.is_file() {
            return (gtk4::Image::from_file(as_path), 18);
        }
        if let Some(ref theme_path) = item.icon_theme_path {
            let tp = Path::new(theme_path);
            if let Some(found) = find_icon_in_theme_path(tp, preferred_name) {
                return (gtk4::Image::from_file(found), 18);
            }
            if let Some(display) = gdk4::Display::default() {
                let icon_theme = gtk4::IconTheme::for_display(&display);
                icon_theme.add_search_path(tp);
            }
        }

        // Build prioritized candidate chain:
        // IMPORTANT: In Arch `breeze-dark`, `devices/32/input-keyboard-symbolic.svg` (selected at
        // 18px @ scale=2 on fractional HiDPI displays like 1.25x) renders as a solid blank white
        // square under GTK 4.24 symbolic recoloring. Prefer crisp `fcitx-kbd` for Fcitx keyboard
        // state, and cap all `*-symbolic` tray icons at 16px (`16@2x/`).
        let mut candidates: Vec<String> = Vec::with_capacity(8);
        if is_fcitx
            && matches!(
                preferred_name,
                "input-keyboard-symbolic" | "input-keyboard" | "fcitx-kbd-symbolic"
            )
        {
            candidates.push("fcitx-kbd".to_string());
        }
        candidates.push(preferred_name.to_string());
        if let Some(stripped_sym) = preferred_name.strip_suffix("-symbolic") {
            candidates.push(stripped_sym.to_string());
        }
        if let Some(stripped_app) = preferred_name.strip_prefix("org.fcitx.Fcitx5.") {
            candidates.push(stripped_app.to_string());
            if let Some(s) = stripped_app.strip_suffix("-symbolic") {
                candidates.push(s.to_string());
            }
        }
        if is_fcitx {
            for fallback in ["fcitx", "org.fcitx.Fcitx5", "input-keyboard-symbolic"] {
                candidates.push(fallback.to_string());
            }
        }

        if let Some(display) = gdk4::Display::default() {
            let icon_theme = gtk4::IconTheme::for_display(&display);
            for cand in &candidates {
                if !cand.is_empty() && icon_theme.has_icon(cand) {
                    let px = if cand.ends_with("-symbolic") { 16 } else { 18 };
                    return (gtk4::Image::from_icon_name(cand), px);
                }
            }
        }
    }

    if let Some(ref pix) = item.icon_pixmap
        && pix.width > 0
        && pix.height > 0
    {
        let stride = (pix.width as usize) * 4;
        if pix.rgba8.len() >= stride * (pix.height as usize)
            && sni_pixmap_has_visible_pixels(&pix.rgba8[..stride * (pix.height as usize)])
        {
            let bytes = glib::Bytes::from(&pix.rgba8);
            let tex = gdk4::MemoryTexture::new(
                pix.width as i32,
                pix.height as i32,
                gdk4::MemoryFormat::R8g8b8a8,
                &bytes,
                stride,
            );
            return (gtk4::Image::from_paintable(Some(&tex)), 18);
        }
    }

    if is_fcitx {
        let fb = resolve_first_available_icon(&[
            "fcitx-kbd",
            "fcitx",
            "org.fcitx.Fcitx5",
            "input-keyboard-symbolic",
        ]);
        let px = if fb.ends_with("-symbolic") { 16 } else { 18 };
        return (gtk4::Image::from_icon_name(fb), px);
    }

    (
        gtk4::Image::from_icon_name("application-x-executable-symbolic"),
        16,
    )
}

fn build_monitor_cell(
    kind: MonitorKind,
    latest_telemetry: &Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    current_edge: &Rc<Cell<DockEdge>>,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> MonitorCell {
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-telemetry-cell");
    btn.set_cursor_from_name(Some("pointer"));

    let inner_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    inner_box.set_halign(gtk4::Align::Center);
    inner_box.set_valign(gtk4::Align::Center);

    let tag_label = gtk4::Label::new(Some(kind.tag()));
    tag_label.add_css_class("nyx-telemetry-tag");

    let val_label = gtk4::Label::new(Some("--"));
    val_label.add_css_class("nyx-telemetry-val");
    val_label.set_justify(gtk4::Justification::Center);

    inner_box.append(&tag_label);
    inner_box.append(&val_label);
    btn.set_child(Some(&inner_box));

    let alt_mode = Rc::new(Cell::new(false));
    let cell = MonitorCell {
        kind,
        btn: btn.clone(),
        inner_box,
        val_label,
        alt_mode: Rc::clone(&alt_mode),
    };

    // Left-click: toggle Usage <-> Temp (CPU/GPU/MEM) or Rate <-> IP (NET).
    {
        let cell_c = cell.clone();
        let tele_c = Rc::clone(latest_telemetry);
        let edge_c = Rc::clone(current_edge);
        let loc_c = Rc::clone(locale);
        btn.connect_clicked(move |_| {
            cell_c.alt_mode.set(!cell_c.alt_mode.get());
            render_monitor_cell(
                &cell_c,
                tele_c.borrow().as_ref(),
                edge_c.get().is_horizontal(),
                loc_c.get(),
            );
        });
    }

    // Right-click: jump straight into Studio (Performance & Hardware / Network).
    {
        let tx = ui_tx.clone();
        let target_tab = kind.studio_tab();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Studio(Some(target_tab)),
                action: SurfaceAction::Open,
            });
        });
        btn.add_controller(right);
    }

    // Intentionally attach NO scroll controller so scroll wheel has zero effect.
    cell
}

fn format_compact_rate(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.1}G", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 10_000_000 {
        format!("{}M", bytes_per_sec / 1_000_000)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1}M", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{}K", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec}B")
    }
}

fn format_tooltip_rate(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.2}GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1}MB/s", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{}KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec}B/s")
    }
}

fn format_vertical_ipv4(ip: &str) -> String {
    let mut parts = ip.split('.');
    if let (Some(a), Some(b), Some(c), Some(d)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    {
        format!("{a}.{b}\n.{c}.{d}")
    } else {
        ip.to_string()
    }
}

fn render_monitor_cell(
    cell: &MonitorCell,
    telemetry: Option<&SystemTelemetrySnapshot>,
    horizontal: bool,
    loc: UiLocale,
) {
    let alt = cell.alt_mode.get();
    if alt {
        cell.btn.add_css_class("alt-mode");
    } else {
        cell.btn.remove_css_class("alt-mode");
    }
    cell.btn.remove_css_class("warn");
    cell.btn.remove_css_class("hot");

    match cell.kind {
        MonitorKind::Cpu => {
            if let Some(tele) = telemetry {
                let pct = tele.cpu.usage_percent.clamp(0.0, 100.0);
                let temp = tele.cpu.package_temp_c;
                let text = if alt {
                    temp.map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "--°C".to_string())
                } else {
                    format!("{pct:.0}%")
                };
                cell.val_label.set_text(&text);

                if pct >= 90.0 || temp.is_some_and(|t| t >= 85.0) {
                    cell.btn.add_css_class("hot");
                } else if pct >= 75.0 || temp.is_some_and(|t| t >= 70.0) {
                    cell.btn.add_css_class("warn");
                }

                let temp_str = temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| tr(loc, "不可用", "N/A").to_string());
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "CPU 占用率 {pct:.0}% · 温度 {temp_str} · 左键切换占用率与温度 · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "CPU Usage {pct:.0}% · Temp {temp_str} · Left-click to toggle · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--°C" } else { "--%" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "CPU 监控 · 左键切换占用率与温度 · 右键打开 Studio",
                    "CPU Monitor · Left-click to toggle usage/temp · Right-click for Studio",
                )));
            }
        }
        MonitorKind::Gpu => {
            if let Some(gpu) = telemetry.and_then(SystemTelemetrySnapshot::primary_gpu) {
                let pct = gpu.busy_percent.clamp(0.0, 100.0);
                let temp = gpu.pkg_temp_c;
                let text = if alt {
                    temp.map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "--°C".to_string())
                } else {
                    format!("{pct:.0}%")
                };
                cell.val_label.set_text(&text);

                if pct >= 90.0 || temp.is_some_and(|t| t >= 80.0) {
                    cell.btn.add_css_class("hot");
                } else if pct >= 75.0 || temp.is_some_and(|t| t >= 65.0) {
                    cell.btn.add_css_class("warn");
                }

                let temp_str = temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| tr(loc, "不可用", "N/A").to_string());
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "GPU 占用率 {pct:.0}% · 温度 {temp_str} · 左键切换占用率与温度 · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "GPU Usage {pct:.0}% · Temp {temp_str} · Left-click to toggle · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--°C" } else { "--%" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "GPU 监控 · 左键切换占用率与温度 · 右键打开 Studio",
                    "GPU Monitor · Left-click to toggle usage/temp · Right-click for Studio",
                )));
            }
        }
        MonitorKind::Mem => {
            if let Some(tele) = telemetry {
                let pct = tele.memory.usage_percent.clamp(0.0, 100.0);
                let temp = tele.memory_temp_c();
                let used_gib = tele.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total_gib = tele.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let text = if alt {
                    temp.map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "--°C".to_string())
                } else {
                    format!("{pct:.0}%")
                };
                cell.val_label.set_text(&text);

                if pct >= 90.0 || temp.is_some_and(|t| t >= 70.0) {
                    cell.btn.add_css_class("hot");
                } else if pct >= 80.0 || temp.is_some_and(|t| t >= 55.0) {
                    cell.btn.add_css_class("warn");
                }

                let temp_str = temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| tr(loc, "无传感器", "No sensor").to_string());
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "MEM 占用率 {pct:.0}% ({used_gib:.1}GiB / {total_gib:.1}GiB) · 温度 {temp_str} · 左键切换占用率与温度 · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "MEM Usage {pct:.0}% ({used_gib:.1}GiB / {total_gib:.1}GiB) · Temp {temp_str} · Left-click to toggle · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--°C" } else { "--%" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "MEM 监控 · 左键切换占用率与温度 · 右键打开 Studio",
                    "MEM Monitor · Left-click to toggle usage/temp · Right-click for Studio",
                )));
            }
        }
        MonitorKind::Net => {
            if let Some(tele) = telemetry {
                let rx = tele.network.rx_bytes_per_sec;
                let tx = tele.network.tx_bytes_per_sec;
                let ip = tele.network.ipv4.as_deref();
                let text = if alt {
                    match ip {
                        Some(addr) if horizontal => addr.to_string(),
                        Some(addr) => format_vertical_ipv4(addr),
                        None => tr(loc, "离线", "Offline").to_string(),
                    }
                } else if horizontal {
                    format!(
                        "↓{} ↑{}",
                        format_compact_rate(rx),
                        format_compact_rate(tx)
                    )
                } else if tx > rx {
                    format!("↑{}", format_compact_rate(tx))
                } else {
                    format!("↓{}", format_compact_rate(rx))
                };
                cell.val_label.set_text(&text);

                let rx_s = format_tooltip_rate(rx);
                let tx_s = format_tooltip_rate(tx);
                let ip_s = ip.unwrap_or_else(|| tr(loc, "未分配", "Unassigned"));
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "NET 下行 {rx_s} · 上行 {tx_s} · IP {ip_s} · 左键切换显示当前 IP · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "NET Down {rx_s} · Up {tx_s} · IP {ip_s} · Left-click to toggle IP · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--" } else { "↓0B" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "NET 监控 · 左键切换显示当前 IP · 右键打开 Studio",
                    "NET Monitor · Left-click to toggle current IP · Right-click for Studio",
                )));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn commit_rail_geometry(
    window: &gtk4::ApplicationWindow,
    root_center: &gtk4::CenterBox,
    start_box: &gtk4::Box,
    workspaces_box: &gtk4::Box,
    running_apps_box: &gtk4::Box,
    center_box: &gtk4::Box,
    clock_box: &gtk4::Box,
    clock_hh_label: &gtk4::Label,
    clock_mm_label: &gtk4::Label,
    clock_day_label: &gtk4::Label,
    clock_inline_label: &gtk4::Label,
    activity_capsule: &gtk4::Box,
    telemetry_pod: &gtk4::Box,
    monitor_cells: &[MonitorCell; 4],
    tray_box: &gtk4::Box,
    controls_pod: &gtk4::Box,
    actions_pod: &gtk4::Box,
    notif_box: &gtk4::Box,
    end_box: &gtk4::Box,
    edge: DockEdge,
    rail_w: i32,
    inset: i32,
    remap_for_edge_change: bool,
) {
    for cls in ["edge-left", "edge-right", "edge-top", "edge-bottom"] {
        root_center.remove_css_class(cls);
    }
    root_center.add_css_class(edge.css_class());

    let horizontal = edge.is_horizontal();
    let orient = if horizontal {
        gtk4::Orientation::Horizontal
    } else {
        gtk4::Orientation::Vertical
    };

    window.set_default_size(
        if horizontal { 0 } else { rail_w },
        if horizontal { 44 } else { 0 },
    );
    root_center.set_size_request(
        if horizontal { -1 } else { rail_w },
        if horizontal { 44 } else { -1 },
    );

    for b in [
        start_box,
        workspaces_box,
        running_apps_box,
        center_box,
        clock_box,
        activity_capsule,
        telemetry_pod,
        tray_box,
        controls_pod,
        actions_pod,
        notif_box,
        end_box,
    ] {
        b.set_orientation(orient);
    }
    for cell in monitor_cells {
        cell.inner_box.set_orientation(orient);
        cell.inner_box.set_spacing(if horizontal { 4 } else { 0 });
    }
    root_center.set_orientation(orient);

    clock_hh_label.set_visible(!horizontal);
    clock_mm_label.set_visible(!horizontal);
    clock_day_label.set_visible(!horizontal);
    clock_inline_label.set_visible(horizontal);

    if gtk4_layer_shell::is_supported() {
        for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            window.set_anchor(e, false);
            window.set_margin(e, 0);
        }
        match edge {
            DockEdge::Left => {
                window.set_anchor(Edge::Left, true);
                window.set_anchor(Edge::Top, true);
                window.set_anchor(Edge::Bottom, true);
                window.set_margin(Edge::Left, inset);
                window.set_margin(Edge::Top, inset);
                window.set_margin(Edge::Bottom, inset);
            }
            DockEdge::Right => {
                window.set_anchor(Edge::Right, true);
                window.set_anchor(Edge::Top, true);
                window.set_anchor(Edge::Bottom, true);
                window.set_margin(Edge::Right, inset);
                window.set_margin(Edge::Top, inset);
                window.set_margin(Edge::Bottom, inset);
            }
            DockEdge::Top => {
                window.set_anchor(Edge::Left, true);
                window.set_anchor(Edge::Right, true);
                window.set_anchor(Edge::Top, true);
                window.set_margin(Edge::Top, inset);
                window.set_margin(Edge::Left, inset);
                window.set_margin(Edge::Right, inset);
            }
            DockEdge::Bottom => {
                window.set_anchor(Edge::Left, true);
                window.set_anchor(Edge::Right, true);
                window.set_anchor(Edge::Bottom, true);
                window.set_margin(Edge::Bottom, inset);
                window.set_margin(Edge::Left, inset);
                window.set_margin(Edge::Right, inset);
            }
        }
        window.auto_exclusive_zone_enable();
    }

    // Force clean unmap/remap when `DockEdge` flips so Niri immediately re-allocates
    // `3072×44` (`Top`/`Bottom`) vs `48×1728` (`Left`/`Right`) with zero stale GTK minimum size!
    if remap_for_edge_change && window.is_visible() {
        window.set_visible(false);
        window.set_visible(true);
    }
}
