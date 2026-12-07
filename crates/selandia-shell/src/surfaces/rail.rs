//! Surface 1: `Nyx Rail` (`namespace = "selandia-rail"`, `Layer::Top`, `auto_exclusive_zone_enable`).
//!
//! Architectural edge spine aligned to the `1.25×` integer physical grid (`48px` / `52px` / `44px`):
//! - Top: Brand/Omni-Ray sigil trigger + Vertical Niri Workspace & 2D Column Pips strip (`01`, `02`...)
//! - Center: Stacked `HH` / `MM` tabular clock + Chinese weekday badge + Dynamic Activity Capsule
//! - Bottom: CPU/Arc B580 micro-bars, Volume (scroll/mute/deck), Net/BT, Perf mode, Unread badge, Deck, Power.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::CornerProfile;
use selandia_ipc::{DockEdge, MediaCommand, PerfMode, ShellSurface, StudioTab, SurfaceAction};
use selandia_sys::{MprisPlaybackStatus, NiriWorkspace};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{
    OmniMode, ShellModel, UiEvent, local_clock_parts, resolve_brand_svg_path, weekday_zh_short,
};
use crate::surfaces::{clear_box_children, init_layer_window};

pub struct NyxRailSurface {
    pub window: gtk4::ApplicationWindow,
    root_center: gtk4::CenterBox,
    start_box: gtk4::Box,
    center_box: gtk4::Box,
    end_box: gtk4::Box,
    workspaces_box: gtk4::Box,
    clock_hh_label: gtk4::Label,
    clock_mm_label: gtk4::Label,
    clock_day_label: gtk4::Label,
    activity_capsule: gtk4::Box,
    mpris_btn: gtk4::Button,
    perf_mode_badge: gtk4::Label,
    awake_dot: gtk4::Image,
    telemetry_area: gtk4::DrawingArea,
    cpu_ratio: Rc<Cell<f64>>,
    gpu_ratio: Rc<Cell<f64>>,
    gpu_temp_c: Rc<Cell<f32>>,
    vol_icon: gtk4::Image,
    net_icon: gtk4::Image,
    perf_icon_label: gtk4::Label,
    notif_badge_label: gtk4::Label,
    notif_icon: gtk4::Image,
    applied_geometry: Rc<Cell<Option<(DockEdge, i32, i32)>>>,
    geometry_timer: Rc<RefCell<Option<glib::SourceId>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl NyxRailSurface {
    pub fn new(app: &gtk4::Application, model: &ShellModel, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("Selandia Nyx Rail"));
        init_layer_window(&window, "selandia-rail", Layer::Top, KeyboardMode::None);

        let root_center = gtk4::CenterBox::new();
        root_center.set_orientation(gtk4::Orientation::Vertical);
        root_center.add_css_class("nyx-rail");

        let start_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        start_box.set_halign(gtk4::Align::Center);

        let center_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        center_box.set_halign(gtk4::Align::Center);
        center_box.set_valign(gtk4::Align::Center);

        let end_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        end_box.set_halign(gtk4::Align::Center);

        // ---------------------------------------------------------------------
        // 1. Top Zone: Brand/Omni-Ray Trigger + Vertical Workspace & Column Strip
        // ---------------------------------------------------------------------
        let brand_btn = gtk4::Button::new();
        brand_btn.add_css_class("nyx-icon-btn");
        brand_btn.set_tooltip_text(Some("夜序全域射线 Omni-Ray (Mod+Space) · 右键打开设置工坊"));
        brand_btn.set_cursor_from_name(Some("pointer"));
        brand_btn.set_size_request(36, 36);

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
                    surface: ShellSurface::Studio(Some(StudioTab::VisualThemes)),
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

        let workspaces_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        workspaces_box.set_halign(gtk4::Align::Center);
        {
            let tx = ui_tx.clone();
            let last_scroll = Rc::new(Cell::new(Instant::now() - Duration::from_secs(1)));
            let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
            scroll.connect_scroll(move |_, _dx, dy| {
                if dy.abs() < 0.05 {
                    return glib::Propagation::Proceed;
                }
                let now = Instant::now();
                if now.duration_since(last_scroll.get()) >= Duration::from_millis(110) {
                    last_scroll.set(now);
                    let dir = if dy > 0.0 { 1 } else { -1 };
                    let _ = tx.send(UiEvent::StepWorkspace(dir));
                }
                glib::Propagation::Stop
            });
            workspaces_box.add_controller(scroll);
        }
        start_box.append(&workspaces_box);

        // ---------------------------------------------------------------------
        // 2. Center Zone: Stacked Tabular Clock + Dynamic Activity Capsule
        // ---------------------------------------------------------------------
        let clock_btn = gtk4::Button::new();
        clock_btn.add_css_class("nyx-icon-btn");
        clock_btn.set_cursor_from_name(Some("pointer"));
        clock_btn.set_tooltip_text(Some("通知与日历抽屉 (Mod+N)"));

        let clock_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        clock_stack.set_halign(gtk4::Align::Center);
        let clock_hh_label = gtk4::Label::new(Some("09"));
        clock_hh_label.add_css_class("nyx-clock");
        let clock_mm_label = gtk4::Label::new(Some("42"));
        clock_mm_label.add_css_class("nyx-clock");
        clock_mm_label.add_css_class("nyx-caption");
        let clock_day_label = gtk4::Label::new(Some("周一"));
        clock_day_label.add_css_class("nyx-overline");
        clock_stack.append(&clock_hh_label);
        clock_stack.append(&clock_mm_label);
        clock_stack.append(&clock_day_label);
        clock_btn.set_child(Some(&clock_stack));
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

        let activity_capsule = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        activity_capsule.add_css_class("nyx-rail-capsule");
        activity_capsule.set_halign(gtk4::Align::Center);

        let mpris_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        mpris_btn.add_css_class("nyx-icon-btn");
        mpris_btn.set_visible(false);
        {
            let tx = ui_tx.clone();
            mpris_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
            });
        }

        let perf_mode_badge = gtk4::Label::new(Some("BAL"));
        perf_mode_badge.add_css_class("nyx-overline");
        perf_mode_badge.set_visible(false);

        let awake_dot = gtk4::Image::from_icon_name("my-caffeine-on-symbolic");
        awake_dot.set_icon_name(Some("weather-clear-symbolic"));
        awake_dot.set_pixel_size(14);
        awake_dot.set_tooltip_text(Some("常亮抑制已开启 (Stay Awake)"));
        awake_dot.set_visible(false);

        activity_capsule.append(&mpris_btn);
        activity_capsule.append(&perf_mode_badge);
        activity_capsule.append(&awake_dot);
        activity_capsule.set_visible(false);
        center_box.append(&activity_capsule);

        // ---------------------------------------------------------------------
        // 3. Bottom Zone: Telemetry Bars, Volume, Net/BT, Perf, Notifications, Deck, Power
        // ---------------------------------------------------------------------
        let cpu_ratio = Rc::new(Cell::new(0.08_f64));
        let gpu_ratio = Rc::new(Cell::new(0.05_f64));
        let gpu_temp_c = Rc::new(Cell::new(42.0_f32));

        let telemetry_area = gtk4::DrawingArea::new();
        telemetry_area.set_content_width(28);
        telemetry_area.set_content_height(28);
        telemetry_area.set_tooltip_text(Some("Core Ultra 7 / Arc B580 实时负载 · 点击打开硬件舱"));
        telemetry_area.set_cursor_from_name(Some("pointer"));
        {
            let cr_cpu = Rc::clone(&cpu_ratio);
            let cr_gpu = Rc::clone(&gpu_ratio);
            let cr_temp = Rc::clone(&gpu_temp_c);
            telemetry_area.set_draw_func(move |_area, cr, width, height| {
                let w = f64::from(width);
                let h = f64::from(height);
                let bar_w = 5.0;
                let left_x = (w * 0.5) - bar_w - 2.0;
                let right_x = (w * 0.5) + 2.0;
                let track_h = (h - 4.0).max(8.0);

                // Background tracks
                cr.set_source_rgba(0.5, 0.58, 0.65, 0.22);
                cr.rectangle(left_x, 2.0, bar_w, track_h);
                cr.rectangle(right_x, 2.0, bar_w, track_h);
                let _ = cr.fill();

                // CPU bar (teal/cyan)
                let cpu_h = (track_h * cr_cpu.get().clamp(0.06, 1.0)).round();
                cr.set_source_rgba(0.22, 0.77, 0.73, 0.92);
                cr.rectangle(left_x, 2.0 + track_h - cpu_h, bar_w, cpu_h);
                let _ = cr.fill();

                // Arc B580 GPU bar (emerald -> amber -> rose by °C)
                let temp = cr_temp.get();
                if temp >= 80.0 {
                    cr.set_source_rgba(1.0, 0.42, 0.54, 0.95);
                } else if temp >= 65.0 {
                    cr.set_source_rgba(1.0, 0.82, 0.40, 0.95);
                } else {
                    cr.set_source_rgba(0.29, 0.87, 0.70, 0.92);
                }
                let gpu_h = (track_h * cr_gpu.get().clamp(0.06, 1.0)).round();
                cr.set_source_rgba(0.36, 0.88, 0.90, 0.92);
                cr.rectangle(right_x, 2.0 + track_h - gpu_h, bar_w, gpu_h);
                let _ = cr.fill();
            });
        }
        {
            let tx = ui_tx.clone();
            let click = gtk4::GestureClick::new();
            click.connect_released(move |_, _, _, _| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::PerformanceHardware)),
                    action: SurfaceAction::Open,
                });
            });
            telemetry_area.add_controller(click);
        }
        end_box.append(&telemetry_area);

        // Volume button (scroll adjusts volume, middle-click mutes, click opens Quick Deck)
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
            let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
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
        end_box.append(&vol_btn);

        // Network / BT status button
        let net_btn = gtk4::Button::new();
        net_btn.add_css_class("nyx-icon-btn");
        net_btn.set_cursor_from_name(Some("pointer"));
        net_btn.set_tooltip_text(Some("网络与蓝牙 · 点击打开快捷控制舱"));
        let net_icon = gtk4::Image::from_icon_name("network-wireless-signal-excellent-symbolic");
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
        end_box.append(&net_btn);

        // Perf mode quick cycle pill
        let perf_btn = gtk4::Button::new();
        perf_btn.add_css_class("nyx-icon-btn");
        perf_btn.set_cursor_from_name(Some("pointer"));
        perf_btn.set_tooltip_text(Some("性能档位切换 (Mod+Ctrl+P)"));
        let perf_icon_label = gtk4::Label::new(Some("平"));
        perf_icon_label.add_css_class("nyx-tabular");
        perf_btn.set_child(Some(&perf_icon_label));
        {
            let tx = ui_tx.clone();
            perf_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CyclePerfMode);
            });
        }
        end_box.append(&perf_btn);

        // Notification Bell + Unread counter badge
        let notif_btn = gtk4::Button::new();
        notif_btn.add_css_class("nyx-icon-btn");
        notif_btn.set_cursor_from_name(Some("pointer"));
        notif_btn.set_tooltip_text(Some("通知中心 (Mod+N) · 中键切换勿扰"));
        let notif_vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        notif_vbox.set_halign(gtk4::Align::Center);
        let notif_icon = gtk4::Image::from_icon_name("preferences-system-notifications-symbolic");
        notif_icon.set_pixel_size(15);
        let notif_badge_label = gtk4::Label::new(Some("0"));
        notif_badge_label.add_css_class("nyx-badge-unread");
        notif_badge_label.add_css_class("nyx-tabular");
        notif_badge_label.set_visible(false);
        notif_vbox.append(&notif_icon);
        notif_vbox.append(&notif_badge_label);
        notif_btn.set_child(Some(&notif_vbox));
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
        end_box.append(&notif_btn);

        // Quick Control Deck trigger
        let deck_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        deck_btn.add_css_class("nyx-icon-btn");
        deck_btn.set_cursor_from_name(Some("pointer"));
        deck_btn.set_tooltip_text(Some("快捷控制舱 Quick Control Deck (Mod+A)"));
        {
            let tx = ui_tx.clone();
            deck_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        end_box.append(&deck_btn);

        // Power overlay button
        let power_btn = gtk4::Button::from_icon_name("system-shutdown-symbolic");
        power_btn.add_css_class("nyx-icon-btn");
        power_btn.set_cursor_from_name(Some("pointer"));
        power_btn.set_tooltip_text(Some("电源控制面板 (Ctrl+Alt+Delete)"));
        {
            let tx = ui_tx.clone();
            power_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Toggle,
                });
            });
        }
        end_box.append(&power_btn);

        root_center.set_start_widget(Some(&start_box));
        root_center.set_center_widget(Some(&center_box));
        root_center.set_end_widget(Some(&end_box));
        window.set_child(Some(&root_center));

        let mut surface = Self {
            window,
            root_center,
            start_box,
            center_box,
            end_box,
            workspaces_box,
            clock_hh_label,
            clock_mm_label,
            clock_day_label,
            activity_capsule,
            mpris_btn,
            perf_mode_badge,
            awake_dot,
            telemetry_area,
            cpu_ratio,
            gpu_ratio,
            gpu_temp_c,
            vol_icon,
            net_icon,
            perf_icon_label,
            notif_badge_label,
            notif_icon,
            applied_geometry: Rc::new(Cell::new(None)),
            geometry_timer: Rc::new(RefCell::new(None)),
            ui_tx,
        };

        surface.apply_geometry_and_edge(model, false);
        surface.refresh_clock();
        surface.sync_from_model(model);
        surface
    }

    /// Re-apply `DockEdge` orientation, `auto_exclusive_zone_enable()`, and exact `rail_width_px`
    /// (`48px` ArchitecturalCrisp, `52px` SoftTactile inset, `44px` TechnicalChamfer).
    /// When `debounce` is `true` (during live theme hot-swaps), coalesces Wayland layer-shell
    /// surface resizes onto a `25ms` settle window so 30-step archetype storms don't thrash EGL swapbuffers.
    pub fn apply_geometry_and_edge(&mut self, model: &ShellModel, debounce: bool) {
        let edge = model.snapshot.rail_edge;
        let rail_w = i32::from(model.theme.geometry.rail_width_px);
        let is_soft_island = model.theme.corner_profile == CornerProfile::SoftTactile;
        let inset = if is_soft_island { 8 } else { 0 };

        if let Some(prev) = self.geometry_timer.borrow_mut().take() {
            prev.remove();
        }

        if self.applied_geometry.get() == Some((edge, rail_w, inset)) {
            return;
        }

        if !debounce {
            self.applied_geometry.set(Some((edge, rail_w, inset)));
            commit_rail_geometry(
                &self.window,
                &self.root_center,
                &self.start_box,
                &self.center_box,
                &self.end_box,
                &self.workspaces_box,
                edge,
                rail_w,
                inset,
            );
            return;
        }

        let applied_ref = Rc::clone(&self.applied_geometry);
        let timer_slot = Rc::clone(&self.geometry_timer);
        let win = self.window.clone();
        let root_c = self.root_center.clone();
        let start_b = self.start_box.clone();
        let center_b = self.center_box.clone();
        let end_b = self.end_box.clone();
        let ws_b = self.workspaces_box.clone();

        let src = glib::timeout_add_local(Duration::from_millis(25), move || {
            *timer_slot.borrow_mut() = None;
            if applied_ref.get() != Some((edge, rail_w, inset)) {
                applied_ref.set(Some((edge, rail_w, inset)));
                commit_rail_geometry(
                    &win, &root_c, &start_b, &center_b, &end_b, &ws_b, edge, rail_w, inset,
                );
            }
            glib::ControlFlow::Break
        });
        *self.geometry_timer.borrow_mut() = Some(src);
    }

    /// Refresh stacked `HH` / `MM` tabular clock & weekday badge.
    pub fn refresh_clock(&self) {
        let (_y, m, d, dow, hh, mm) = local_clock_parts();
        self.clock_hh_label.set_text(&format!("{hh:02}"));
        self.clock_mm_label.set_text(&format!("{mm:02}"));
        self.clock_day_label.set_text(weekday_zh_short(dow));
        self.clock_day_label
            .set_tooltip_text(Some(&format!("{m:02}月{d:02}日 · {}", weekday_zh_short(dow))));
    }

    /// Fast `O(1)` update of the notification unread counter & DND icon during high-rate D-Bus bursts
    /// without tearing down or recreating workspace pills.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        if dnd_enabled {
            self.notif_icon
                .set_icon_name(Some("notifications-disabled-symbolic"));
        } else {
            self.notif_icon
                .set_icon_name(Some("preferences-system-notifications-symbolic"));
        }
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

    /// Synchronize workspaces, 2D column pips, audio/network/perf/DND/unread indicators from `model`.
    pub fn sync_from_model(&self, model: &ShellModel) {
        self.rebuild_workspaces(model);

        // Volume icon
        let vol_icon_name = if model.snapshot.audio_muted || model.snapshot.audio_volume_percent == 0 {
            "audio-volume-muted-symbolic"
        } else if model.snapshot.audio_volume_percent < 35 {
            "audio-volume-low-symbolic"
        } else if model.snapshot.audio_volume_percent < 75 {
            "audio-volume-medium-symbolic"
        } else {
            "audio-volume-high-symbolic"
        };
        self.vol_icon.set_icon_name(Some(vol_icon_name));
        self.vol_icon.set_tooltip_text(Some(&format!(
            "音量 {}%{} · 滚轮调节 / 中键静音",
            model.snapshot.audio_volume_percent,
            if model.snapshot.audio_muted { " (静音)" } else { "" }
        )));

        // Network icon
        let net_icon_name = match &model.network_status {
            Some(st) if !st.connected => "network-offline-symbolic",
            Some(st) if st.primary_connection_type.contains("ethernet") => {
                "network-wired-symbolic"
            }
            Some(st) if st.wifi_enabled => "network-wireless-signal-excellent-symbolic",
            _ => "network-wired-symbolic",
        };
        self.net_icon.set_icon_name(Some(net_icon_name));

        // Perf glyph & Activity Capsule
        let (short_zh, badge_code) = match model.snapshot.perf_mode {
            PerfMode::Eco => ("节", "ECO"),
            PerfMode::Balanced => ("平", "BAL"),
            PerfMode::Performance => ("性", "PERF"),
            PerfMode::Gaming => ("游", "GAME"),
        };
        self.perf_icon_label.set_text(short_zh);

        let mpris_playing = model
            .mpris
            .as_ref()
            .is_some_and(|t| t.status == MprisPlaybackStatus::Playing);
        self.mpris_btn.set_visible(mpris_playing);
        if let Some(ref track) = model.mpris {
            self.mpris_btn.set_tooltip_text(Some(&format!(
                "♫ {} — {} (点击播放/暂停)",
                track.title, track.artist
            )));
        }

        let show_perf_badge = matches!(
            model.snapshot.perf_mode,
            PerfMode::Performance | PerfMode::Gaming
        );
        self.perf_mode_badge.set_text(badge_code);
        self.perf_mode_badge.set_visible(show_perf_badge);
        self.awake_dot.set_visible(model.snapshot.idle_inhibited);
        self.activity_capsule
            .set_visible(mpris_playing || show_perf_badge || model.snapshot.idle_inhibited);

        // Notification unread badge & DND state
        if model.snapshot.dnd_enabled {
            self.notif_icon
                .set_icon_name(Some("notifications-disabled-symbolic"));
        } else {
            self.notif_icon
                .set_icon_name(Some("preferences-system-notifications-symbolic"));
        }
        let unread = model.snapshot.unread_notifications;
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

        // Telemetry bars update if fresh sample exists
        if let Some(ref tele) = model.telemetry {
            self.cpu_ratio
                .set(f64::from(tele.cpu.usage_percent) / 100.0);
            if let Some(gpu) = tele.primary_gpu() {
                self.gpu_ratio.set(f64::from(gpu.busy_percent) / 100.0);
                self.gpu_temp_c.set(gpu.pkg_temp_c.unwrap_or(42.0));
            }
            self.telemetry_area.queue_draw();
        }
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

            let pill_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            pill_box.set_halign(gtk4::Align::Center);
            pill_box.set_valign(gtk4::Align::Center);

            let num_lbl = gtk4::Label::new(Some(&format!("{:02}", ws.idx)));
            num_lbl.add_css_class("nyx-workspace-index");
            pill_box.append(&num_lbl);

            // Live 2D horizontal column pips inside the focused/active workspace pill!
            if ws.is_focused || ws.is_active {
                let pips = model.niri.workspace_column_pips(ws.id);
                let total_cols = pips.total_columns.clamp(1, 5);
                let focused_col = pips.focused_column.unwrap_or(1).clamp(1, total_cols);
                let pips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
                pips_row.set_halign(gtk4::Align::Center);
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
}

#[allow(clippy::too_many_arguments)]
fn commit_rail_geometry(
    window: &gtk4::ApplicationWindow,
    root_center: &gtk4::CenterBox,
    start_box: &gtk4::Box,
    center_box: &gtk4::Box,
    end_box: &gtk4::Box,
    workspaces_box: &gtk4::Box,
    edge: DockEdge,
    rail_w: i32,
    inset: i32,
) {
    for cls in ["edge-left", "edge-right", "edge-top", "edge-bottom"] {
        root_center.remove_css_class(cls);
    }

    let horizontal = matches!(edge, DockEdge::Top | DockEdge::Bottom);
    let orient = if horizontal {
        gtk4::Orientation::Horizontal
    } else {
        gtk4::Orientation::Vertical
    };
    root_center.set_orientation(orient);
    start_box.set_orientation(orient);
    center_box.set_orientation(orient);
    end_box.set_orientation(orient);
    workspaces_box.set_orientation(orient);

    match edge {
        DockEdge::Left => {
            root_center.add_css_class("edge-left");
            root_center.set_size_request(rail_w, -1);
        }
        DockEdge::Right => {
            root_center.add_css_class("edge-right");
            root_center.set_size_request(rail_w, -1);
        }
        DockEdge::Top => {
            root_center.add_css_class("edge-top");
            root_center.set_size_request(-1, 40);
        }
        DockEdge::Bottom => {
            root_center.add_css_class("edge-bottom");
            root_center.set_size_request(-1, 40);
        }
    }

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
}
