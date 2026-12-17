//! Surface 2: `Quick Control Deck` (`namespace = "selandia-deck"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `384px` wide edge-anchored bento control deck next to Nyx Rail (`8px` margin, `16px` inner
//! `GtkRevealer` shadow margin, `PropagationPhase::Capture` `Esc` to close + `Tab`/arrow navigation
//! across sliders, bento buttons & wireless peripheral battery card, 100% single-language `ZhCn`/`EnUs` copy).

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{
    MediaCommand, PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
use selandia_sys::{
    BluetoothDeviceInfo, MprisPlaybackStatus, NetworkStatus, WirelessBatteryDevice,
    WirelessChargingState,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, QuickDeckSection, ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    clear_box_children, init_layer_window, install_reliable_focus_grab,
    resolve_first_available_icon, trigger_reliable_focus_grab, wallpaper_icon_name,
};

pub struct QuickDeckSurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    card: gtk4::Box,
    sliders_card: gtk4::Box,
    bento_grid: gtk4::Grid,
    perf_strip: gtk4::Box,
    brand_label: gtk4::Label,
    uptime_label: gtk4::Label,
    next_wp_btn: gtk4::Button,
    studio_btn: gtk4::Button,
    lock_btn: gtk4::Button,
    pwr_btn: gtk4::Button,
    vol_scale: gtk4::Scale,
    vol_value_label: gtk4::Label,
    vol_mute_btn: gtk4::Button,
    overamp_btn: gtk4::Button,
    sink_expand_btn: gtk4::Button,
    sink_revealer: gtk4::Revealer,
    sink_list_box: gtk4::Box,
    bright_scale: gtk4::Scale,
    bright_value_label: gtk4::Label,
    night_light_btn: gtk4::Button,
    wifi_card: gtk4::Box,
    wifi_toggle_btn: gtk4::Button,
    wifi_title: gtk4::Label,
    wifi_subtitle: gtk4::Label,
    wifi_expand_btn: gtk4::Button,
    wifi_revealer: gtk4::Revealer,
    wifi_list_box: gtk4::Box,
    bt_card: gtk4::Box,
    bt_toggle_btn: gtk4::Button,
    bt_title: gtk4::Label,
    bt_subtitle: gtk4::Label,
    bt_expand_btn: gtk4::Button,
    bt_revealer: gtk4::Revealer,
    bt_list_box: gtk4::Box,
    wireless_card: gtk4::Box,
    wireless_title: gtk4::Label,
    wireless_refresh_btn: gtk4::Button,
    wireless_manage_btn: gtk4::Button,
    wireless_list_box: gtk4::Box,
    perf_hdr: gtk4::Label,
    perf_subtitle: gtk4::Label,
    perf_auto_btn: gtk4::Button,
    perf_stage_btns: [gtk4::Button; 4],
    dnd_card: gtk4::Button,
    dnd_title: gtk4::Label,
    dnd_subtitle: gtk4::Label,
    awake_card: gtk4::Button,
    awake_title: gtk4::Label,
    awake_subtitle: gtk4::Label,
    archetype_card: gtk4::Box,
    arch_cycle_btn: gtk4::Button,
    arch_title: gtk4::Label,
    archetype_subtitle: gtk4::Label,
    polarity_btn: gtk4::Button,
    mpris_card: gtk4::Box,
    mpris_title: gtk4::Label,
    mpris_artist: gtk4::Label,
    mpris_prev_btn: gtk4::Button,
    mpris_play_btn: gtk4::Button,
    mpris_next_btn: gtk4::Button,
    tele_cpu_key: gtk4::Label,
    tele_cpu_val: gtk4::Label,
    tele_gpu_key: gtk4::Label,
    tele_gpu_val: gtk4::Label,
    tele_mem_key: gtk4::Label,
    tele_mem_val: gtk4::Label,
    suppress_slider_signals: Rc<Cell<bool>>,
    pending_focus: Rc<Cell<bool>>,
    sink_sig: Cell<u64>,
    wifi_sig: Cell<u64>,
    bt_sig: Cell<u64>,
    wireless_sig: Cell<u64>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl QuickDeckSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "Selandia 快捷控制舱",
            "Selandia Quick Control Deck",
        )));
        init_layer_window(
            &window,
            "selandia-deck",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );
        anchor_flyout_for_kind(&window, model.snapshot.rail_edge, FlyoutKind::QuickDeck);

        let pending_focus = Rc::new(Cell::new(false));

        let revealer = gtk4::Revealer::new();
        // Crossfade keeps the Wayland surface dimensions constant during open/close instead of
        // morphing width/height across intermediate Slide steps (which forces Mesa EGL `/dmabuf`
        // backbuffer reallocations and ~36ms frame stalls).
        revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        revealer.set_reveal_child(true);

        let gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let sub_gap = (gap / 2).max(4);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        card.add_css_class("nyx-quick-deck");
        card.set_size_request(384, -1);
        card.set_margin_top(0);
        card.set_margin_bottom(0);
        card.set_margin_start(0);
        card.set_margin_end(0);

        let suppress_slider_signals = Rc::new(Cell::new(false));

        // ---------------------------------------------------------------------
        // 1. Header (`Selandia Nyx`, tabular uptime, `Studio`, `Lock`, `Power`)
        // ---------------------------------------------------------------------
        let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        title_col.set_hexpand(true);
        let brand_label = gtk4::Label::new(Some(tr(
            loc,
            "Selandia Nyx 快捷控制舱",
            "Selandia Nyx Control Deck",
        )));
        brand_label.add_css_class("nyx-section-title");
        brand_label.set_halign(gtk4::Align::Start);
        let uptime_label = gtk4::Label::new(None);
        uptime_label.add_css_class("nyx-caption");
        uptime_label.add_css_class("nyx-tabular");
        uptime_label.set_halign(gtk4::Align::Start);
        title_col.append(&brand_label);
        title_col.append(&uptime_label);
        header_row.append(&title_col);

        let next_wp_btn = gtk4::Button::from_icon_name(wallpaper_icon_name());
        next_wp_btn.add_css_class("nyx-action-btn");
        next_wp_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            next_wp_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CycleWallpaper);
            });
        }

        let studio_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        studio_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            studio_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                    action: SurfaceAction::Open,
                });
            });
        }

        let lock_btn = gtk4::Button::from_icon_name("system-lock-screen-symbolic");
        lock_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            lock_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::ExecutePowerAction(PowerActionKind::Lock));
            });
        }

        let pwr_btn = gtk4::Button::from_icon_name("system-shutdown-symbolic");
        pwr_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            pwr_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::PowerMenu,
                    action: SurfaceAction::Open,
                });
            });
        }

        header_row.append(&next_wp_btn);
        header_row.append(&studio_btn);
        header_row.append(&lock_btn);
        header_row.append(&pwr_btn);
        card.append(&header_row);

        // ---------------------------------------------------------------------
        // 2. Tactile Volume & Brightness Sliders + Inline Expanders
        // ---------------------------------------------------------------------
        let sliders_card = gtk4::Box::new(gtk4::Orientation::Vertical, gap.min(10));
        sliders_card.add_css_class("nyx-bento-card");

        let vol_row = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        let vol_mute_btn = gtk4::Button::from_icon_name("audio-volume-high-symbolic");
        vol_mute_btn.add_css_class("nyx-icon-btn");
        {
            let tx = ui_tx.clone();
            vol_mute_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleMute);
            });
        }
        let vol_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
        vol_scale.add_css_class("nyx-tactile-slider");
        vol_scale.set_draw_value(false);
        vol_scale.set_hexpand(true);
        {
            let tx = ui_tx.clone();
            let sup = Rc::clone(&suppress_slider_signals);
            vol_scale.connect_value_changed(move |scale| {
                if sup.get() {
                    return;
                }
                let pct = scale.value().round().clamp(0.0, 150.0) as u16;
                let _ = tx.send(UiEvent::SetVolumePercent(pct));
            });
        }
        let vol_value_label = gtk4::Label::new(Some("65%"));
        vol_value_label.add_css_class("nyx-telemetry-value");
        vol_value_label.set_width_chars(4);

        let overamp_btn = gtk4::Button::with_label("150%");
        overamp_btn.add_css_class("nyx-chip");
        {
            let tx = ui_tx.clone();
            let scale_ref = vol_scale.clone();
            let sup = Rc::clone(&suppress_slider_signals);
            overamp_btn.connect_clicked(move |btn| {
                if sup.get() {
                    return;
                }
                let next = !btn.has_css_class("active");
                scale_ref.set_range(0.0, if next { 150.0 } else { 100.0 });
                let _ = tx.send(UiEvent::SetOveramp(next));
            });
        }

        let sink_expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        sink_expand_btn.add_css_class("nyx-icon-btn");
        let sink_revealer = gtk4::Revealer::new();
        sink_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        sink_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        sink_revealer.set_reveal_child(false);
        let sink_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        sink_revealer.set_child(Some(&sink_list_box));

        vol_row.append(&vol_mute_btn);
        vol_row.append(&vol_scale);
        vol_row.append(&vol_value_label);
        vol_row.append(&overamp_btn);
        vol_row.append(&sink_expand_btn);
        sliders_card.append(&vol_row);
        sliders_card.append(&sink_revealer);

        let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        let bright_icon = gtk4::Image::from_icon_name("display-brightness-symbolic");
        bright_icon.set_pixel_size(16);
        bright_icon.set_margin_start(6);
        bright_icon.set_margin_end(6);

        let bright_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 100.0, 1.0);
        bright_scale.add_css_class("nyx-tactile-slider");
        bright_scale.set_draw_value(false);
        bright_scale.set_hexpand(true);
        {
            let tx = ui_tx.clone();
            let sup = Rc::clone(&suppress_slider_signals);
            bright_scale.connect_value_changed(move |scale| {
                if sup.get() {
                    return;
                }
                let pct = scale.value().round().clamp(1.0, 100.0) as u8;
                let _ = tx.send(UiEvent::SetBrightnessPercent(pct));
            });
        }

        let bright_value_label = gtk4::Label::new(Some("100%"));
        bright_value_label.add_css_class("nyx-telemetry-value");
        bright_value_label.set_width_chars(4);

        let night_light_btn = gtk4::Button::with_label(tr(loc, "4200K 夜览", "4200K Warm"));
        night_light_btn.add_css_class("nyx-chip");
        {
            let tx = ui_tx.clone();
            night_light_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleNightLight);
            });
        }

        bright_row.append(&bright_icon);
        bright_row.append(&bright_scale);
        bright_row.append(&bright_value_label);
        bright_row.append(&night_light_btn);
        sliders_card.append(&bright_row);
        card.append(&sliders_card);

        // ---------------------------------------------------------------------
        // 3. 2×3 Interactive Bento Grid
        // ---------------------------------------------------------------------
        let bento_grid = gtk4::Grid::new();
        bento_grid.set_column_spacing(gap.min(10) as u32);
        bento_grid.set_row_spacing(gap.min(10) as u32);
        bento_grid.set_column_homogeneous(true);

        // Tile (0,0): Wi-Fi
        let wifi_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        wifi_card.add_css_class("nyx-bento-card");
        let wifi_toggle_btn = gtk4::Button::new();
        wifi_toggle_btn.add_css_class("nyx-icon-btn");
        wifi_toggle_btn.set_hexpand(true);
        let wifi_txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let wifi_title = gtk4::Label::new(Some(tr(loc, "无线网络", "Wi-Fi")));
        wifi_title.set_halign(gtk4::Align::Start);
        let wifi_subtitle = gtk4::Label::new(None);
        wifi_subtitle.add_css_class("nyx-caption");
        wifi_subtitle.set_halign(gtk4::Align::Start);
        wifi_subtitle.set_ellipsize(pango::EllipsizeMode::End);
        wifi_txt_col.append(&wifi_title);
        wifi_txt_col.append(&wifi_subtitle);
        wifi_toggle_btn.set_child(Some(&wifi_txt_col));
        {
            let tx = ui_tx.clone();
            wifi_toggle_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleWifiRadio);
            });
        }

        let wifi_expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        wifi_expand_btn.add_css_class("nyx-icon-btn");
        let wifi_revealer = gtk4::Revealer::new();
        wifi_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        wifi_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        let wifi_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        wifi_list_box.add_css_class("nyx-bento-card");
        wifi_revealer.set_child(Some(&wifi_list_box));
        wifi_card.append(&wifi_toggle_btn);
        wifi_card.append(&wifi_expand_btn);
        bento_grid.attach(&wifi_card, 0, 0, 1, 1);

        // Tile (1,0): Bluetooth
        let bt_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        bt_card.add_css_class("nyx-bento-card");
        let bt_toggle_btn = gtk4::Button::new();
        bt_toggle_btn.add_css_class("nyx-icon-btn");
        bt_toggle_btn.set_hexpand(true);
        let bt_txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let bt_title = gtk4::Label::new(Some(tr(loc, "蓝牙设备", "Bluetooth")));
        bt_title.set_halign(gtk4::Align::Start);
        let bt_subtitle = gtk4::Label::new(None);
        bt_subtitle.add_css_class("nyx-caption");
        bt_subtitle.set_halign(gtk4::Align::Start);
        bt_subtitle.set_ellipsize(pango::EllipsizeMode::End);
        bt_txt_col.append(&bt_title);
        bt_txt_col.append(&bt_subtitle);
        bt_toggle_btn.set_child(Some(&bt_txt_col));
        {
            let tx = ui_tx.clone();
            bt_toggle_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleBluetoothPower);
            });
        }

        let bt_expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        bt_expand_btn.add_css_class("nyx-icon-btn");
        let bt_revealer = gtk4::Revealer::new();
        bt_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        bt_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        let bt_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        bt_list_box.add_css_class("nyx-bento-card");
        bt_revealer.set_child(Some(&bt_list_box));
        bt_card.append(&bt_toggle_btn);
        bt_card.append(&bt_expand_btn);
        bento_grid.attach(&bt_card, 1, 0, 1, 1);

        // Wire accordion behavior: opening one expander closes the others and updates chevron state
        {
            let s_rev = sink_revealer.clone();
            let s_btn = sink_expand_btn.clone();
            let w_rev = wifi_revealer.clone();
            let w_btn = wifi_expand_btn.clone();
            let b_rev = bt_revealer.clone();
            let b_btn = bt_expand_btn.clone();
            sink_expand_btn.connect_clicked(move |_| {
                let next = !s_rev.reveals_child();
                apply_expander_pair(&s_rev, &s_btn, next);
                if next {
                    apply_expander_pair(&w_rev, &w_btn, false);
                    apply_expander_pair(&b_rev, &b_btn, false);
                }
            });
        }
        {
            let s_rev = sink_revealer.clone();
            let s_btn = sink_expand_btn.clone();
            let w_rev = wifi_revealer.clone();
            let w_btn = wifi_expand_btn.clone();
            let b_rev = bt_revealer.clone();
            let b_btn = bt_expand_btn.clone();
            let tx = ui_tx.clone();
            wifi_expand_btn.connect_clicked(move |_| {
                let next = !w_rev.reveals_child();
                apply_expander_pair(&w_rev, &w_btn, next);
                if next {
                    apply_expander_pair(&s_rev, &s_btn, false);
                    apply_expander_pair(&b_rev, &b_btn, false);
                    let _ = tx.send(UiEvent::RefreshWifiScan);
                }
            });
        }
        {
            let s_rev = sink_revealer.clone();
            let s_btn = sink_expand_btn.clone();
            let w_rev = wifi_revealer.clone();
            let w_btn = wifi_expand_btn.clone();
            let b_rev = bt_revealer.clone();
            let b_btn = bt_expand_btn.clone();
            let tx = ui_tx.clone();
            bt_expand_btn.connect_clicked(move |_| {
                let next = !b_rev.reveals_child();
                apply_expander_pair(&b_rev, &b_btn, next);
                if next {
                    apply_expander_pair(&s_rev, &s_btn, false);
                    apply_expander_pair(&w_rev, &w_btn, false);
                    let _ = tx.send(UiEvent::RefreshBluetooth);
                }
            });
        }

        // Tile (0,1): Do Not Disturb
        let (dnd_card, dnd_title, dnd_subtitle) = build_simple_bento_button(
            tr(loc, "勿扰模式", "Do Not Disturb"),
            tr(loc, "允许横幅提醒", "Alerts Allowed"),
        );
        {
            let tx = ui_tx.clone();
            dnd_card.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }
        bento_grid.attach(&dnd_card, 0, 1, 1, 1);

        // Tile (1,1): Stay Awake
        let (awake_card, awake_title, awake_subtitle) = build_simple_bento_button(
            tr(loc, "常亮防休眠", "Stay Awake"),
            tr(loc, "遵循空闲策略", "Standard Idle Timer"),
        );
        {
            let tx = ui_tx.clone();
            awake_card.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleIdleInhibit);
            });
        }
        bento_grid.attach(&awake_card, 1, 1, 1, 1);

        // Tile (0,2): Performance Summary + Auto toggle
        let perf_tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        perf_tile.add_css_class("nyx-bento-card");
        let perf_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        perf_col.set_hexpand(true);
        let perf_hdr = gtk4::Label::new(Some(tr(loc, "性能调度", "Performance")));
        perf_hdr.set_halign(gtk4::Align::Start);
        let perf_subtitle = gtk4::Label::new(Some(PerfMode::Balanced.label(loc)));
        perf_subtitle.add_css_class("nyx-caption");
        perf_subtitle.set_halign(gtk4::Align::Start);
        perf_col.append(&perf_hdr);
        perf_col.append(&perf_subtitle);

        let perf_auto_btn = gtk4::Button::with_label(tr(loc, "自动", "Auto"));
        perf_auto_btn.add_css_class("nyx-chip");
        perf_auto_btn.set_valign(gtk4::Align::Center);
        {
            let tx = ui_tx.clone();
            perf_auto_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::TogglePerfAuto);
            });
        }
        perf_tile.append(&perf_col);
        perf_tile.append(&perf_auto_btn);
        bento_grid.attach(&perf_tile, 0, 2, 1, 1);

        // Tile (1,2): Live Structural Archetype & Dark/Light Cycle
        let archetype_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        archetype_card.add_css_class("nyx-bento-card");
        let arch_cycle_btn = gtk4::Button::new();
        arch_cycle_btn.add_css_class("nyx-icon-btn");
        arch_cycle_btn.set_hexpand(true);
        let arch_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let arch_title = gtk4::Label::new(Some(tr(loc, "结构原型", "Archetype")));
        arch_title.set_halign(gtk4::Align::Start);
        let archetype_subtitle = gtk4::Label::new(None);
        archetype_subtitle.add_css_class("nyx-caption");
        archetype_subtitle.set_halign(gtk4::Align::Start);
        archetype_subtitle.set_ellipsize(pango::EllipsizeMode::End);
        arch_col.append(&arch_title);
        arch_col.append(&archetype_subtitle);
        arch_cycle_btn.set_child(Some(&arch_col));
        {
            let tx = ui_tx.clone();
            arch_cycle_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CycleArchetypeTheme);
            });
        }

        let polarity_btn = gtk4::Button::with_label(model.theme.mode.label(loc));
        polarity_btn.add_css_class("nyx-chip");
        polarity_btn.set_valign(gtk4::Align::Center);
        {
            let tx = ui_tx.clone();
            polarity_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDarkLight);
            });
        }
        archetype_card.append(&arch_cycle_btn);
        archetype_card.append(&polarity_btn);
        bento_grid.attach(&archetype_card, 1, 2, 1, 1);

        card.append(&bento_grid);
        card.append(&wifi_revealer);
        card.append(&bt_revealer);

        // ---------------------------------------------------------------------
        // 3B. Glanceable Wireless Peripheral Batteries Card (auto-visible when non-empty)
        // ---------------------------------------------------------------------
        let wireless_card = gtk4::Box::new(gtk4::Orientation::Vertical, sub_gap);
        wireless_card.add_css_class("nyx-bento-card");
        wireless_card.set_visible(false);

        let wireless_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let wireless_title = gtk4::Label::new(Some(tr(
            loc,
            "无线外设电量",
            "Wireless Batteries",
        )));
        wireless_title.set_halign(gtk4::Align::Start);
        wireless_title.set_xalign(0.0);
        wireless_title.set_hexpand(true);

        let wireless_refresh_btn = gtk4::Button::from_icon_name(resolve_first_available_icon(&[
            "view-refresh-symbolic",
            "system-reboot-symbolic",
        ]));
        wireless_refresh_btn.add_css_class("nyx-icon-btn");
        wireless_refresh_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            wireless_refresh_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::RefreshWirelessBatteries);
            });
        }

        let wireless_manage_btn = gtk4::Button::with_label(tr(loc, "管理", "Manage"));
        wireless_manage_btn.add_css_class("nyx-chip");
        wireless_manage_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            wireless_manage_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::PerformanceGaming)),
                    action: SurfaceAction::Open,
                });
            });
        }

        wireless_hdr_row.append(&wireless_title);
        wireless_hdr_row.append(&wireless_refresh_btn);
        wireless_hdr_row.append(&wireless_manage_btn);
        wireless_card.append(&wireless_hdr_row);

        let wireless_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        wireless_card.append(&wireless_list_box);
        card.append(&wireless_card);

        // ---------------------------------------------------------------------
        // 4. 4-Stage `PerfMode` Segmented Pills Strip
        // ---------------------------------------------------------------------
        let perf_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        perf_strip.set_homogeneous(false);
        let perf_stage_btns = PerfMode::ALL.map(|mode| {
            let b = gtk4::Button::with_label(mode.label(loc));
            b.add_css_class("nyx-perf-pill");
            b.set_hexpand(true);
            b.set_cursor_from_name(Some("pointer"));
            let tx = ui_tx.clone();
            b.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::SetPerfMode(mode));
            });
            perf_strip.append(&b);
            b
        });
        card.append(&perf_strip);

        // ---------------------------------------------------------------------
        // 5. MPRIS Media Player Card
        // ---------------------------------------------------------------------
        let mpris_card = gtk4::Box::new(gtk4::Orientation::Horizontal, gap.min(10));
        mpris_card.add_css_class("nyx-bento-card");
        let mpris_icon = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
        mpris_icon.set_pixel_size(24);
        let mpris_meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        mpris_meta_col.set_hexpand(true);
        let mpris_title = gtk4::Label::new(None);
        mpris_title.set_halign(gtk4::Align::Start);
        mpris_title.set_ellipsize(pango::EllipsizeMode::End);
        let mpris_artist = gtk4::Label::new(None);
        mpris_artist.add_css_class("nyx-caption");
        mpris_artist.set_halign(gtk4::Align::Start);
        mpris_artist.set_ellipsize(pango::EllipsizeMode::End);
        mpris_meta_col.append(&mpris_title);
        mpris_meta_col.append(&mpris_artist);

        let mpris_prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        mpris_prev_btn.add_css_class("nyx-icon-btn");
        {
            let tx = ui_tx.clone();
            mpris_prev_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::Previous));
            });
        }
        let mpris_play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        mpris_play_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            mpris_play_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
            });
        }
        let mpris_next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        mpris_next_btn.add_css_class("nyx-icon-btn");
        {
            let tx = ui_tx.clone();
            mpris_next_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::Next));
            });
        }

        mpris_card.append(&mpris_icon);
        mpris_card.append(&mpris_meta_col);
        mpris_card.append(&mpris_prev_btn);
        mpris_card.append(&mpris_play_btn);
        mpris_card.append(&mpris_next_btn);
        card.append(&mpris_card);

        // ---------------------------------------------------------------------
        // 6. Live Hardware Telemetry 2-Column Footer Grid
        // ---------------------------------------------------------------------
        let tele_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        tele_card.add_css_class("nyx-preview-pane");
        let tele_grid = gtk4::Grid::new();
        tele_grid.set_column_spacing(8);
        tele_grid.set_row_spacing(3);

        let (tele_cpu_key, tele_cpu_val) = build_telemetry_row("CPU");
        let (tele_gpu_key, tele_gpu_val) = build_telemetry_row("GPU");
        let (tele_mem_key, tele_mem_val) = build_telemetry_row(tr(loc, "内存", "RAM"));

        tele_grid.attach(&tele_cpu_key, 0, 0, 1, 1);
        tele_grid.attach(&tele_cpu_val, 1, 0, 1, 1);
        tele_grid.attach(&tele_gpu_key, 0, 1, 1, 1);
        tele_grid.attach(&tele_gpu_val, 1, 1, 1, 1);
        tele_grid.attach(&tele_mem_key, 0, 2, 1, 1);
        tele_grid.attach(&tele_mem_val, 1, 2, 1, 1);

        tele_card.append(&tele_grid);
        card.append(&tele_card);

        revealer.set_child(Some(&card));
        window.set_child(Some(&revealer));

        install_reliable_focus_grab(&window, &vol_scale, &pending_focus);

        // Dynamic capture-phase keyboard navigation across visible, sensitive, mapped focusable widgets
        {
            let win_ref = window.clone();
            let card_ref = card.clone();
            let vs = vol_scale.clone();
            let bs = bright_scale.clone();
            let horizontal_rows: Vec<Vec<gtk4::Widget>> = vec![
                vec![
                    next_wp_btn.clone().upcast(),
                    studio_btn.clone().upcast(),
                    lock_btn.clone().upcast(),
                    pwr_btn.clone().upcast(),
                ],
                // Bento row 0: Wi-Fi & Bluetooth
                vec![
                    wifi_toggle_btn.clone().upcast(),
                    wifi_expand_btn.clone().upcast(),
                    bt_toggle_btn.clone().upcast(),
                    bt_expand_btn.clone().upcast(),
                ],
                // Bento row 1: Do Not Disturb & Stay Awake
                vec![dnd_card.clone().upcast(), awake_card.clone().upcast()],
                // Bento row 2: Performance Auto & Archetype/Polarity
                vec![
                    perf_auto_btn.clone().upcast(),
                    arch_cycle_btn.clone().upcast(),
                    polarity_btn.clone().upcast(),
                ],
                vec![
                    wireless_refresh_btn.clone().upcast(),
                    wireless_manage_btn.clone().upcast(),
                ],
                vec![
                    perf_stage_btns[0].clone().upcast(),
                    perf_stage_btns[1].clone().upcast(),
                    perf_stage_btns[2].clone().upcast(),
                    perf_stage_btns[3].clone().upcast(),
                ],
                vec![
                    mpris_prev_btn.clone().upcast(),
                    mpris_play_btn.clone().upcast(),
                    mpris_next_btn.clone().upcast(),
                ],
            ];
            let sink_rev = sink_revealer.clone();
            let sink_btn = sink_expand_btn.clone();
            let wifi_rev = wifi_revealer.clone();
            let wifi_btn = wifi_expand_btn.clone();
            let bt_rev = bt_revealer.clone();
            let bt_btn = bt_expand_btn.clone();
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
                let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);

                if keyval == gdk4::Key::Escape {
                    let collapsed_anchor = if sink_rev.reveals_child() {
                        apply_expander_pair(&sink_rev, &sink_btn, false);
                        Some(sink_btn.clone())
                    } else if wifi_rev.reveals_child() {
                        apply_expander_pair(&wifi_rev, &wifi_btn, false);
                        Some(wifi_btn.clone())
                    } else if bt_rev.reveals_child() {
                        apply_expander_pair(&bt_rev, &bt_btn, false);
                        Some(bt_btn.clone())
                    } else {
                        None
                    };
                    if let Some(anchor) = collapsed_anchor {
                        let _ = anchor.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::QuickDeck,
                        action: SurfaceAction::Close,
                    });
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Tab
                    || keyval == gdk4::Key::ISO_Left_Tab
                    || keyval == gdk4::Key::Down
                    || keyval == gdk4::Key::Up
                {
                    let backward = shift
                        || keyval == gdk4::Key::ISO_Left_Tab
                        || keyval == gdk4::Key::Up;
                    step_dynamic_focus_ring(&win_ref, &card_ref, if backward { -1 } else { 1 });
                    return glib::Propagation::Stop;
                }

                if keyval == gdk4::Key::Left || keyval == gdk4::Key::Right {
                    let delta = if keyval == gdk4::Key::Right { 5 } else { -5 };
                    if let Some(focused) = GtkWindowExt::focus(&win_ref) {
                        if focused == vs || focused.is_ancestor(&vs) || vs.is_ancestor(&focused) {
                            let _ = tx.send(UiEvent::StepVolume(delta));
                            return glib::Propagation::Stop;
                        }
                        if focused == bs || focused.is_ancestor(&bs) || bs.is_ancestor(&focused) {
                            if bs.is_sensitive() {
                                let _ = tx.send(UiEvent::StepBrightness(delta));
                            }
                            return glib::Propagation::Stop;
                        }
                    }
                    let step = if delta > 0 { 1 } else { -1 };
                    if !try_step_horizontal_row(&win_ref, &horizontal_rows, step as isize) {
                        step_dynamic_focus_ring(&win_ref, &card_ref, step);
                    }
                    return glib::Propagation::Stop;
                }

                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        let surface = Self {
            window,
            revealer,
            anim_gen: Rc::new(Cell::new(0)),
            card,
            sliders_card,
            bento_grid,
            perf_strip,
            brand_label,
            uptime_label,
            next_wp_btn,
            studio_btn,
            lock_btn,
            pwr_btn,
            vol_scale,
            vol_value_label,
            vol_mute_btn,
            overamp_btn,
            sink_expand_btn,
            sink_revealer,
            sink_list_box,
            bright_scale,
            bright_value_label,
            night_light_btn,
            wifi_card,
            wifi_toggle_btn,
            wifi_title,
            wifi_subtitle,
            wifi_expand_btn,
            wifi_revealer,
            wifi_list_box,
            bt_card,
            bt_toggle_btn,
            bt_title,
            bt_subtitle,
            bt_expand_btn,
            bt_revealer,
            bt_list_box,
            wireless_card,
            wireless_title,
            wireless_refresh_btn,
            wireless_manage_btn,
            wireless_list_box,
            perf_hdr,
            perf_subtitle,
            perf_auto_btn,
            perf_stage_btns,
            dnd_card,
            dnd_title,
            dnd_subtitle,
            awake_card,
            awake_title,
            awake_subtitle,
            archetype_card,
            arch_cycle_btn,
            arch_title,
            archetype_subtitle,
            polarity_btn,
            mpris_card,
            mpris_title,
            mpris_artist,
            mpris_prev_btn,
            mpris_play_btn,
            mpris_next_btn,
            tele_cpu_key,
            tele_cpu_val,
            tele_gpu_key,
            tele_gpu_val,
            tele_mem_key,
            tele_mem_val,
            suppress_slider_signals,
            pending_focus,
            sink_sig: Cell::new(0),
            wifi_sig: Cell::new(0),
            bt_sig: Cell::new(0),
            wireless_sig: Cell::new(0),
            ui_tx,
        };
        surface.sync_from_model(model);
        surface
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.vol_scale, &self.pending_focus);
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.revealer, 150, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        animate_revealer_close(&self.revealer, 150, reduced_motion, &self.anim_gen);
    }

    pub fn expanded_section(&self) -> QuickDeckSection {
        if self.sink_revealer.reveals_child() {
            QuickDeckSection::Audio
        } else if self.wifi_revealer.reveals_child() {
            QuickDeckSection::Wifi
        } else if self.bt_revealer.reveals_child() {
            QuickDeckSection::Bluetooth
        } else {
            QuickDeckSection::None
        }
    }

    pub fn expand_section(&self, section: QuickDeckSection) {
        apply_expander_pair(
            &self.sink_revealer,
            &self.sink_expand_btn,
            section == QuickDeckSection::Audio,
        );
        apply_expander_pair(
            &self.wifi_revealer,
            &self.wifi_expand_btn,
            section == QuickDeckSection::Wifi,
        );
        apply_expander_pair(
            &self.bt_revealer,
            &self.bt_expand_btn,
            section == QuickDeckSection::Bluetooth,
        );
    }

    /// Lightweight slider/mute/overamp update during rapid drag or key step events without tearing down lists.
    pub fn sync_sliders_only(&self, model: &ShellModel) {
        let loc = model.locale();
        self.suppress_slider_signals.set(true);
        let max_vol = if model.audio.overamp_enabled || model.snapshot.audio_volume_percent > 100 {
            150.0
        } else {
            100.0
        };
        self.vol_scale.set_range(0.0, max_vol);
        self.vol_scale
            .set_value(f64::from(model.snapshot.audio_volume_percent));
        self.bright_scale
            .set_value(f64::from(model.snapshot.brightness_percent));
        set_active_class(&self.overamp_btn, model.audio.overamp_enabled);
        self.suppress_slider_signals.set(false);

        self.vol_value_label
            .set_text(&format!("{}%", model.snapshot.audio_volume_percent));
        let mute_tip = tr(loc, "静音切换", "Toggle Mute");
        self.vol_mute_btn
            .set_icon_name(if model.snapshot.audio_muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
        self.vol_mute_btn.set_tooltip_text(Some(mute_tip));
        self.vol_mute_btn
            .update_property(&[gtk4::accessible::Property::Label(mute_tip)]);

        let vol_tip = tr(loc, "系统音量", "System Volume");
        self.vol_scale.set_tooltip_text(Some(vol_tip));
        self.vol_scale
            .update_property(&[gtk4::accessible::Property::Label(vol_tip)]);

        self.bright_scale.set_sensitive(model.brightness_available);
        if model.brightness_available {
            self.bright_value_label
                .set_text(&format!("{}%", model.snapshot.brightness_percent));
            let btip = tr(loc, "调节屏幕亮度", "Display Brightness");
            self.bright_scale.set_tooltip_text(Some(btip));
            self.bright_scale
                .update_property(&[gtk4::accessible::Property::Label(btip)]);
        } else {
            self.bright_value_label.set_text("--%");
            let btip = tr(loc, "无可调背光设备", "No adjustable backlight");
            self.bright_scale.set_tooltip_text(Some(btip));
            self.bright_scale
                .update_property(&[gtk4::accessible::Property::Label(btip)]);
        }
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };
        self.revealer.set_transition_duration(rev_dur);
        self.sink_revealer.set_transition_duration(rev_dur);
        self.wifi_revealer.set_transition_duration(rev_dur);
        self.bt_revealer.set_transition_duration(rev_dur);
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::QuickDeck);
    }

    /// Fast `O(1)` update for live theme, corner-profile, or spacing changes while `QuickDeck`
    /// is open without clearing/rebuilding device list boxes or resetting accessible labels.
    pub fn sync_theme_only(&self, model: &ShellModel) {
        let loc = model.locale();
        let gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let sub_gap = (gap / 2).max(4);
        self.card.set_spacing(gap);
        self.card.set_margin_top(0);
        self.card.set_margin_bottom(0);
        self.card.set_margin_start(0);
        self.card.set_margin_end(0);
        self.sliders_card.set_spacing(gap.min(10));
        self.bento_grid.set_column_spacing(gap.min(10) as u32);
        self.bento_grid.set_row_spacing(gap.min(10) as u32);
        self.wireless_card.set_spacing(sub_gap);
        self.perf_strip.set_spacing(sub_gap);

        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };
        self.revealer.set_transition_duration(rev_dur);
        self.sink_revealer.set_transition_duration(rev_dur);
        self.wifi_revealer.set_transition_duration(rev_dur);
        self.bt_revealer.set_transition_duration(rev_dur);

        let up_secs = model.started_at.elapsed().as_secs();
        let up_h = up_secs / 3600;
        let up_m = (up_secs % 3600) / 60;
        let up_txt = match loc {
            UiLocale::ZhCn => format!("会话 {up_h:02}:{up_m:02} · {}", model.theme.label(loc)),
            UiLocale::EnUs => format!("Session {up_h:02}:{up_m:02} · {}", model.theme.label(loc)),
        };
        self.uptime_label.set_text(&up_txt);
        self.archetype_subtitle
            .set_text(model.theme.corner_profile.label(loc));
        self.polarity_btn.set_label(model.theme.mode.label(loc));
        set_active_class(&self.polarity_btn, !model.snapshot.dark_mode);
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        let gap = i32::from(model.theme.geometry.layout_gap_px).max(4);
        let sub_gap = (gap / 2).max(4);
        self.card.set_spacing(gap);
        self.card.set_margin_top(0);
        self.card.set_margin_bottom(0);
        self.card.set_margin_start(0);
        self.card.set_margin_end(0);
        self.sliders_card.set_spacing(gap.min(10));
        self.bento_grid.set_column_spacing(gap.min(10) as u32);
        self.bento_grid.set_row_spacing(gap.min(10) as u32);
        self.wireless_card.set_spacing(sub_gap);
        self.perf_strip.set_spacing(sub_gap);

        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };
        self.revealer.set_transition_duration(rev_dur);
        self.sink_revealer.set_transition_duration(rev_dur);
        self.wifi_revealer.set_transition_duration(rev_dur);
        self.bt_revealer.set_transition_duration(rev_dur);

        self.window.set_title(Some(tr(
            loc,
            "Selandia 快捷控制舱",
            "Selandia Quick Control Deck",
        )));
        self.brand_label.set_text(tr(
            loc,
            "Selandia Nyx 快捷控制舱",
            "Selandia Nyx Control Deck",
        ));

        let up_secs = model.started_at.elapsed().as_secs();
        let up_h = up_secs / 3600;
        let up_m = (up_secs % 3600) / 60;
        let up_txt = match loc {
            UiLocale::ZhCn => format!("会话 {up_h:02}:{up_m:02} · {}", model.theme.label(loc)),
            UiLocale::EnUs => format!("Session {up_h:02}:{up_m:02} · {}", model.theme.label(loc)),
        };
        self.uptime_label.set_text(&up_txt);

        // Tooltips, accessible labels & static titles
        let wp_tip = tr(loc, "切换下一张壁纸", "Next Wallpaper");
        self.next_wp_btn.set_tooltip_text(Some(wp_tip));
        self.next_wp_btn
            .update_property(&[gtk4::accessible::Property::Label(wp_tip)]);

        let studio_tip = tr(loc, "打开 Selandia Studio 设置 (Mod+I)", "Open Selandia Studio (Mod+I)");
        self.studio_btn.set_tooltip_text(Some(studio_tip));
        self.studio_btn
            .update_property(&[gtk4::accessible::Property::Label(studio_tip)]);

        let lock_tip = tr(loc, "立即锁定屏幕 (Mod+L)", "Lock Screen (Mod+L)");
        self.lock_btn.set_tooltip_text(Some(lock_tip));
        self.lock_btn
            .update_property(&[gtk4::accessible::Property::Label(lock_tip)]);

        let pwr_tip = tr(loc, "电源控制面板", "Power Menu");
        self.pwr_btn.set_tooltip_text(Some(pwr_tip));
        self.pwr_btn
            .update_property(&[gtk4::accessible::Property::Label(pwr_tip)]);

        let overamp_tip = tr(loc, "切换 150% 超幅音量上限", "Toggle 150% Overamp Limit");
        self.overamp_btn.set_tooltip_text(Some(overamp_tip));
        self.overamp_btn
            .update_property(&[gtk4::accessible::Property::Label(overamp_tip)]);

        let sink_tip = tr(loc, "展开音频输出设备", "Audio Output Devices");
        self.sink_expand_btn.set_tooltip_text(Some(sink_tip));
        self.sink_expand_btn
            .update_property(&[gtk4::accessible::Property::Label(sink_tip)]);

        let nl_tip = tr(loc, "切换 4200K 硬件护眼夜览", "Toggle 4200K Night Light");
        self.night_light_btn.set_tooltip_text(Some(nl_tip));
        self.night_light_btn
            .update_property(&[gtk4::accessible::Property::Label(nl_tip)]);

        self.wifi_title.set_text(tr(loc, "无线网络", "Wi-Fi"));
        let wifi_toggle_tip = tr(loc, "点击切换无线开关", "Click to toggle Wi-Fi");
        self.wifi_toggle_btn.set_tooltip_text(Some(wifi_toggle_tip));
        self.wifi_toggle_btn
            .update_property(&[gtk4::accessible::Property::Label(wifi_toggle_tip)]);

        let wifi_exp_tip = tr(loc, "扫描并选择 Wi-Fi 热点", "Scan Wi-Fi Networks");
        self.wifi_expand_btn.set_tooltip_text(Some(wifi_exp_tip));
        self.wifi_expand_btn
            .update_property(&[gtk4::accessible::Property::Label(wifi_exp_tip)]);

        self.bt_title.set_text(tr(loc, "蓝牙设备", "Bluetooth"));
        let bt_toggle_tip = tr(loc, "点击切换蓝牙开关", "Click to toggle Bluetooth");
        self.bt_toggle_btn.set_tooltip_text(Some(bt_toggle_tip));
        self.bt_toggle_btn
            .update_property(&[gtk4::accessible::Property::Label(bt_toggle_tip)]);

        let bt_exp_tip = tr(loc, "查看已配对蓝牙外设", "Paired Bluetooth Devices");
        self.bt_expand_btn.set_tooltip_text(Some(bt_exp_tip));
        self.bt_expand_btn
            .update_property(&[gtk4::accessible::Property::Label(bt_exp_tip)]);

        self.wireless_title
            .set_text(tr(loc, "无线外设电量", "Wireless Batteries"));
        let wb_refresh_tip = tr(loc, "刷新无线外设电量", "Refresh Wireless Batteries");
        self.wireless_refresh_btn
            .set_tooltip_text(Some(wb_refresh_tip));
        self.wireless_refresh_btn
            .update_property(&[gtk4::accessible::Property::Label(wb_refresh_tip)]);

        let wb_manage_lbl = tr(loc, "管理", "Manage");
        self.wireless_manage_btn.set_label(wb_manage_lbl);
        let wb_manage_tip = tr(
            loc,
            "前往 Studio 外设与电源管理",
            "Open Studio Peripherals & Power",
        );
        self.wireless_manage_btn
            .set_tooltip_text(Some(wb_manage_tip));
        self.wireless_manage_btn
            .update_property(&[gtk4::accessible::Property::Label(wb_manage_tip)]);

        self.dnd_title
            .set_text(tr(loc, "勿扰模式", "Do Not Disturb"));
        self.awake_title
            .set_text(tr(loc, "常亮防休眠", "Stay Awake"));
        self.perf_hdr
            .set_text(tr(loc, "性能调度", "Performance"));
        self.perf_auto_btn.set_label(tr(loc, "自动", "Auto"));
        self.perf_auto_btn.set_tooltip_text(Some(tr(
            loc,
            "焦点进入游戏窗口时自动提频与低延迟音频",
            "Auto-boost frequency & low-latency audio for games",
        )));
        self.arch_title
            .set_text(tr(loc, "结构原型", "Archetype"));
        self.arch_cycle_btn.set_tooltip_text(Some(tr(
            loc,
            "实时切换三种结构圆角与边栏宽度原型",
            "Cycle across the 3 structural corner & rail archetypes",
        )));
        self.polarity_btn.set_tooltip_text(Some(tr(
            loc,
            "切换深色与浅色模式",
            "Toggle Dark / Light Mode",
        )));
        let prev_tip = tr(loc, "上一曲", "Previous Track");
        self.mpris_prev_btn.set_tooltip_text(Some(prev_tip));
        self.mpris_prev_btn
            .update_property(&[gtk4::accessible::Property::Label(prev_tip)]);
        let play_tip = tr(loc, "播放或暂停", "Play / Pause");
        self.mpris_play_btn.set_tooltip_text(Some(play_tip));
        self.mpris_play_btn
            .update_property(&[gtk4::accessible::Property::Label(play_tip)]);
        let next_tip = tr(loc, "下一曲", "Next Track");
        self.mpris_next_btn.set_tooltip_text(Some(next_tip));
        self.mpris_next_btn
            .update_property(&[gtk4::accessible::Property::Label(next_tip)]);

        self.sync_sliders_only(model);
        set_active_class(&self.night_light_btn, model.night_light_enabled);
        let nl_lbl = match loc {
            UiLocale::ZhCn => format!("{}K 夜览", model.night_light_kelvin),
            UiLocale::EnUs => format!("{}K Warm", model.night_light_kelvin),
        };
        self.night_light_btn.set_label(&nl_lbl);

        // Rebuild inline PipeWire sink picker only when sink list/locale changes
        let sink_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            model.audio.sinks.len().hash(&mut h);
            for sink in &model.audio.sinks {
                sink.name.hash(&mut h);
                sink.description.hash(&mut h);
                sink.is_default.hash(&mut h);
                sink.volume_percent.hash(&mut h);
            }
            h.finish()
        };
        if self.sink_sig.get() != sink_sig {
            self.sink_sig.set(sink_sig);
            clear_box_children(&self.sink_list_box);
            if model.audio.sinks.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "默认音频输出通道",
                    "Default Audio Output",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                self.sink_list_box.append(&empty);
            } else {
                for sink in &model.audio.sinks {
                    let row_text = format!(
                        "{}{} ({}%)",
                        if sink.is_default { "● " } else { "○ " },
                        sink.description,
                        sink.volume_percent
                    );
                    let row_btn = make_ellipsized_list_row(&row_text);
                    set_active_class(&row_btn, sink.is_default);
                    let name = sink.name.clone();
                    let tx = self.ui_tx.clone();
                    row_btn.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::SelectSink(name.clone()));
                    });
                    self.sink_list_box.append(&row_btn);
                }
            }
        }

        // Wi-Fi card & inline SSID list
        let wifi_on = model
            .network_status
            .as_ref()
            .is_some_and(|s| s.wifi_enabled);
        set_active_class(&self.wifi_card, wifi_on);
        let wifi_sub = format_wifi_tile_subtitle(model.network_status.as_ref(), loc);
        self.wifi_subtitle.set_text(&wifi_sub);

        let wifi_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            wifi_on.hash(&mut h);
            model.wifi_scanning.hash(&mut h);
            model.wifi_aps.len().hash(&mut h);
            for ap in model.wifi_aps.iter().take(6) {
                ap.ssid.hash(&mut h);
                ap.active.hash(&mut h);
                ap.signal_percent.hash(&mut h);
            }
            h.finish()
        };
        if self.wifi_sig.get() != wifi_sig {
            self.wifi_sig.set(wifi_sig);
            clear_box_children(&self.wifi_list_box);
            if model.wifi_scanning {
                let lbl = gtk4::Label::new(Some(tr(loc, "正在扫描…", "Scanning…")));
                lbl.add_css_class("nyx-caption");
                lbl.set_halign(gtk4::Align::Start);
                self.wifi_list_box.append(&lbl);
            } else if model.wifi_aps.is_empty() {
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未发现无线热点",
                    "No access points found",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_halign(gtk4::Align::Start);
                self.wifi_list_box.append(&lbl);
            } else {
                for ap in model.wifi_aps.iter().take(6) {
                    let row_text = format!(
                        "{}{} · {}%",
                        if ap.active { "● " } else { "" },
                        ap.ssid,
                        ap.signal_percent
                    );
                    let b = make_ellipsized_list_row(&row_text);
                    set_active_class(&b, ap.active);
                    let ssid = ap.ssid.clone();
                    let is_active = ap.active;
                    let tx = self.ui_tx.clone();
                    b.connect_clicked(move |_| {
                        if is_active {
                            let _ = tx.send(UiEvent::DisconnectWifi);
                        } else {
                            let _ = tx.send(UiEvent::ConnectWifiSsid(ssid.clone()));
                        }
                    });
                    self.wifi_list_box.append(&b);
                }
            }
            let rescan_btn = gtk4::Button::with_label(if model.wifi_scanning {
                tr(loc, "正在扫描…", "Scanning…")
            } else {
                tr(loc, "重新扫描", "Scan Again")
            });
            rescan_btn.add_css_class("nyx-menu-row");
            rescan_btn.set_sensitive(wifi_on && !model.wifi_scanning);
            {
                let tx = self.ui_tx.clone();
                rescan_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::RefreshWifiScan);
                });
            }
            self.wifi_list_box.append(&rescan_btn);
        }

        // Bluetooth card & inline paired device list
        let bt_on = model
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.powered);
        set_active_class(&self.bt_card, bt_on);
        let bt_sub = format_bluetooth_tile_subtitle(bt_on, &model.bluetooth.devices, loc);
        self.bt_subtitle.set_text(&bt_sub);

        let bt_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            model.bluetooth.devices.len().hash(&mut h);
            for dev in model.bluetooth.devices.iter().take(6) {
                dev.object_path.hash(&mut h);
                dev.name.hash(&mut h);
                dev.connected.hash(&mut h);
                dev.battery_percent.hash(&mut h);
            }
            h.finish()
        };
        if self.bt_sig.get() != bt_sig {
            self.bt_sig.set(bt_sig);
            clear_box_children(&self.bt_list_box);
            if model.bluetooth.devices.is_empty() {
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "无已配对蓝牙外设",
                    "No paired Bluetooth devices",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_halign(gtk4::Align::Start);
                self.bt_list_box.append(&lbl);
            } else {
                for dev in model.bluetooth.devices.iter().take(6) {
                    let row_text = format_bluetooth_device_row(dev, loc);
                    let b = make_ellipsized_list_row(&row_text);
                    set_active_class(&b, dev.connected);
                    let path = dev.object_path.clone();
                    let next_conn = !dev.connected;
                    let tx = self.ui_tx.clone();
                    b.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::ToggleBluetoothDevice {
                            object_path: path.clone(),
                            connect: next_conn,
                        });
                    });
                    self.bt_list_box.append(&b);
                }
            }
        }

        // Wireless Peripheral Batteries Card (auto-visible when non-empty, signature-hashed)
        self.sync_wireless_batteries(model);

        // Focus DND & Awake tiles
        set_active_class(&self.dnd_card, model.snapshot.dnd_enabled);
        self.dnd_subtitle.set_text(if model.snapshot.dnd_enabled {
            tr(loc, "已静默横幅弹窗", "Popups Silenced")
        } else {
            tr(loc, "允许横幅提醒", "Alerts Allowed")
        });

        set_active_class(&self.awake_card, model.snapshot.idle_inhibited);
        self.awake_subtitle
            .set_text(if model.snapshot.idle_inhibited {
                tr(loc, "已阻止自动休眠", "Idle Sleep Blocked")
            } else {
                tr(loc, "遵循空闲策略", "Standard Idle Timer")
            });

        // Perf pills & Auto toggle
        set_active_class(&self.perf_auto_btn, model.snapshot.perf_auto);
        self.perf_subtitle
            .set_text(model.snapshot.perf_mode.label(loc));

        let css_classes = ["eco", "balanced", "performance", "gaming"];
        for (idx, &mode) in PerfMode::ALL.iter().enumerate() {
            let btn = &self.perf_stage_btns[idx];
            btn.set_label(mode.label(loc));
            for c in css_classes {
                btn.remove_css_class(c);
            }
            if model.snapshot.perf_mode == mode {
                btn.add_css_class(css_classes[idx]);
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }

        // Structural Archetype & Polarity tile
        let _ = &self.archetype_card;
        self.archetype_subtitle
            .set_text(model.theme.corner_profile.label(loc));
        self.polarity_btn.set_label(model.theme.mode.label(loc));
        set_active_class(&self.polarity_btn, !model.snapshot.dark_mode);

        // MPRIS card
        let _ = &self.mpris_card;
        let has_track = model.mpris.is_some();
        self.mpris_prev_btn.set_sensitive(has_track);
        self.mpris_play_btn.set_sensitive(has_track);
        self.mpris_next_btn.set_sensitive(has_track);
        if let Some(ref track) = model.mpris {
            self.mpris_title.set_text(if track.title.is_empty() {
                &track.player_identity
            } else {
                &track.title
            });
            self.mpris_artist.set_text(if track.artist.is_empty() {
                &track.player_identity
            } else {
                &track.artist
            });
            self.mpris_play_btn
                .set_icon_name(if track.status == MprisPlaybackStatus::Playing {
                    "media-playback-pause-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });
        } else {
            self.mpris_title
                .set_text(tr(loc, "暂无活跃媒体播放", "No Active Media"));
            self.mpris_artist
                .set_text(tr(loc, "启动播放器以控制媒体", "Start a player to control media"));
            self.mpris_play_btn
                .set_icon_name("media-playback-start-symbolic");
        }

        // Hardware Telemetry 2-column grid (real detected model or `--`, never hardcoded models!)
        self.tele_cpu_key.set_text("CPU");
        self.tele_mem_key.set_text(tr(loc, "内存", "RAM"));
        if let Some(ref tele) = model.telemetry {
            let cpu_temp = tele
                .cpu
                .package_temp_c
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "--°C".into());
            let cpu_val = format!(
                "{:>3.0}% · {} · {}MHz",
                tele.cpu.usage_percent, cpu_temp, tele.cpu.cur_freq_mhz
            );
            self.tele_cpu_val.set_text(&cpu_val);
            self.tele_cpu_val.set_tooltip_text(Some(&cpu_val));

            if let Some(gpu) = tele.primary_gpu() {
                let model_clean = gpu.info.model_name.trim();
                let gpu_key = if model_clean.is_empty() {
                    "GPU".to_string()
                } else {
                    format!("GPU {model_clean}")
                };
                self.tele_gpu_key.set_text(&gpu_key);
                self.tele_gpu_key.set_tooltip_text(Some(&gpu_key));

                let vram_used_gib = (gpu.vram_used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let vram_tot_gib = (gpu.vram_total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let watts = gpu
                    .power_watts
                    .map(|w| format!("{w:.0}W"))
                    .unwrap_or_else(|| "--W".into());
                let gtemp = gpu
                    .pkg_temp_c
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| "--°C".into());
                let gpu_val = match loc {
                    UiLocale::ZhCn => format!(
                        "{:>3.0}% · 显存 {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                    UiLocale::EnUs => format!(
                        "{:>3.0}% · VRAM {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                };
                let gpu_full = format!("{gpu_key}: {gpu_val}");
                self.tele_gpu_val.set_text(&gpu_val);
                self.tele_gpu_val.set_tooltip_text(Some(&gpu_full));
            } else {
                self.tele_gpu_key.set_text("GPU");
                self.tele_gpu_val.set_text("--");
                let tip = tr(loc, "未检测到显卡设备", "No GPU detected");
                self.tele_gpu_key.set_tooltip_text(Some(tip));
                self.tele_gpu_val.set_tooltip_text(Some(tip));
            }

            let ram_used_gib = (tele.memory.used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let ram_tot_gib = (tele.memory.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let mem_val = format!(
                "{:>3.0}% · {:.1}GiB / {:.1}GiB",
                tele.memory.usage_percent, ram_used_gib, ram_tot_gib
            );
            self.tele_mem_val.set_text(&mem_val);
            self.tele_mem_val.set_tooltip_text(Some(&mem_val));
        } else {
            self.tele_cpu_val.set_text("--");
            self.tele_cpu_val.set_tooltip_text(None);
            self.tele_gpu_key.set_text("GPU");
            self.tele_gpu_key.set_tooltip_text(None);
            self.tele_gpu_val.set_text("--");
            self.tele_gpu_val.set_tooltip_text(None);
            self.tele_mem_val.set_text("--");
            self.tele_mem_val.set_tooltip_text(None);
        }
    }

    pub fn collapse_expanders(&self) {
        apply_expander_pair(&self.sink_revealer, &self.sink_expand_btn, false);
        apply_expander_pair(&self.wifi_revealer, &self.wifi_expand_btn, false);
        apply_expander_pair(&self.bt_revealer, &self.bt_expand_btn, false);
    }

    fn sync_wireless_batteries(&self, model: &ShellModel) {
        let loc = model.locale();
        let devices = &model.wireless_batteries.devices;
        self.wireless_card.set_visible(!devices.is_empty());
        if devices.is_empty() {
            if self.wireless_sig.get() != 0 {
                self.wireless_sig.set(0);
                clear_box_children(&self.wireless_list_box);
            }
            return;
        }

        let wireless_sig = compute_wireless_batteries_signature(devices, loc);
        if self.wireless_sig.get() != wireless_sig {
            self.wireless_sig.set(wireless_sig);
            clear_box_children(&self.wireless_list_box);
            for dev in devices {
                self.wireless_list_box
                    .append(&build_wireless_battery_device_row(dev, loc, &self.ui_tx));
            }
        }
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        keyval == 0xff1b
    }
}

fn apply_expander_pair(revealer: &gtk4::Revealer, btn: &gtk4::Button, open: bool) {
    revealer.set_reveal_child(open);
    btn.set_icon_name(if open {
        "pan-up-symbolic"
    } else {
        "pan-down-symbolic"
    });
    set_active_class(btn, open);
}

fn make_ellipsized_list_row(text: &str) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-action-btn");
    let lbl = gtk4::Label::new(Some(text));
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_max_width_chars(34);
    btn.set_child(Some(&lbl));
    btn.set_tooltip_text(Some(text));
    btn.update_property(&[gtk4::accessible::Property::Label(text)]);
    btn
}

fn build_telemetry_row(key: &str) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key));
    k.add_css_class("nyx-telemetry-value");
    k.add_css_class("nyx-caption");
    k.set_halign(gtk4::Align::Start);
    k.set_xalign(0.0);
    k.set_ellipsize(pango::EllipsizeMode::End);
    k.set_max_width_chars(18);

    let v = gtk4::Label::new(Some("--"));
    v.add_css_class("nyx-telemetry-value");
    v.add_css_class("nyx-caption");
    v.set_halign(gtk4::Align::Start);
    v.set_xalign(0.0);
    v.set_hexpand(true);
    v.set_ellipsize(pango::EllipsizeMode::End);
    (k, v)
}

fn collect_focusable_widgets(node: &gtk4::Widget, out: &mut Vec<gtk4::Widget>) {
    if !node.is_visible() || !node.is_sensitive() || !node.is_mapped() {
        return;
    }
    if let Some(rev) = node.downcast_ref::<gtk4::Revealer>()
        && !rev.reveals_child()
    {
        return;
    }
    if node.is_focusable() {
        out.push(node.clone());
        return;
    }
    let mut child = node.first_child();
    while let Some(c) = child {
        collect_focusable_widgets(&c, out);
        child = c.next_sibling();
    }
}

fn step_ring_index(cur_pos: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match cur_pos {
        Some(i) => (i as isize + delta).rem_euclid(len as isize) as usize,
        None => 0,
    })
}

fn try_step_horizontal_row(
    window: &gtk4::ApplicationWindow,
    rows: &[Vec<gtk4::Widget>],
    delta: isize,
) -> bool {
    let Some(cur) = GtkWindowExt::focus(window) else {
        return false;
    };
    for row in rows {
        let active: Vec<&gtk4::Widget> = row
            .iter()
            .filter(|w| w.is_visible() && w.is_sensitive() && w.is_mapped() && w.is_focusable())
            .collect();
        if let Some(pos) = active
            .iter()
            .position(|w| **w == cur || cur.is_ancestor(*w) || w.is_ancestor(&cur))
            && let Some(next_idx) = step_ring_index(Some(pos), active.len(), delta)
        {
            let _ = active[next_idx].grab_focus();
            return true;
        }
    }
    false
}

fn step_dynamic_focus_ring(
    window: &gtk4::ApplicationWindow,
    root: &gtk4::Box,
    delta: i32,
) {
    let mut visible: Vec<gtk4::Widget> = Vec::with_capacity(32);
    collect_focusable_widgets(root.upcast_ref(), &mut visible);
    if visible.is_empty() {
        return;
    }
    let cur_pos = GtkWindowExt::focus(window).and_then(|cur| {
        visible
            .iter()
            .position(|w| *w == cur || cur.is_ancestor(w) || w.is_ancestor(&cur))
    });
    if let Some(next_idx) = step_ring_index(cur_pos, visible.len(), delta as isize) {
        let _ = visible[next_idx].grab_focus();
    }
}

fn build_simple_bento_button(title: &str, subtitle: &str) -> (gtk4::Button, gtk4::Label, gtk4::Label) {
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-bento-card");
    btn.set_cursor_from_name(Some("pointer"));
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let t = gtk4::Label::new(Some(title));
    t.set_halign(gtk4::Align::Start);
    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nyx-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&t);
    col.append(&sub);
    btn.set_child(Some(&col));
    (btn, t, sub)
}

fn format_wifi_tile_subtitle(status: Option<&NetworkStatus>, loc: UiLocale) -> String {
    match status {
        Some(st) if !st.wifi_enabled => tr(loc, "无线已关闭", "Wi-Fi Off").to_string(),
        Some(st) => st.active_ssid.clone().unwrap_or_else(|| {
            if st.connected {
                tr(loc, "有线网络在线", "Wired Connected").into()
            } else {
                tr(loc, "未连接", "Disconnected").into()
            }
        }),
        None => tr(loc, "正在检测…", "Detecting…").to_string(),
    }
}

fn format_bluetooth_tile_subtitle(
    powered: bool,
    devices: &[BluetoothDeviceInfo],
    loc: UiLocale,
) -> String {
    if let Some(dev) = devices.iter().find(|d| d.connected) {
        match dev.battery_percent {
            Some(bat) => format!("{} · {bat}%", dev.name),
            None => dev.name.clone(),
        }
    } else if powered {
        tr(loc, "已开启 · 未连接", "On · Idle").to_string()
    } else {
        tr(loc, "已关闭", "Off").to_string()
    }
}

fn format_bluetooth_device_row(dev: &BluetoothDeviceInfo, loc: UiLocale) -> String {
    let bat_suffix = dev
        .battery_percent
        .map(|p| match loc {
            UiLocale::ZhCn => format!(" · 电量 {p}%"),
            UiLocale::EnUs => format!(" · {p}%"),
        })
        .unwrap_or_default();
    format!(
        "{}{}{}",
        if dev.connected { "● " } else { "○ " },
        dev.name,
        bat_suffix
    )
}

fn set_active_class(widget: &impl IsA<gtk4::Widget>, active: bool) {
    if active {
        widget.as_ref().add_css_class("active");
    } else {
        widget.as_ref().remove_css_class("active");
    }
}

fn compute_wireless_batteries_signature(
    devices: &[WirelessBatteryDevice],
    loc: UiLocale,
) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    devices.len().hash(&mut h);
    for dev in devices {
        dev.id.hash(&mut h);
        dev.name.hash(&mut h);
        dev.kind.hash(&mut h);
        dev.source.hash(&mut h);
        dev.percent.hash(&mut h);
        dev.charging_state.hash(&mut h);
        dev.needs_udev_permission.hash(&mut h);
    }
    h.finish()
}

fn wireless_charging_badge_label(
    state: WirelessChargingState,
    loc: UiLocale,
) -> Option<&'static str> {
    match state {
        WirelessChargingState::Charging => Some(tr(loc, "充电中", "Charging")),
        WirelessChargingState::Full => Some(tr(loc, "已充满", "Full")),
        WirelessChargingState::Discharging
        | WirelessChargingState::NotCharging
        | WirelessChargingState::Unknown => None,
    }
}

fn build_wireless_battery_device_row(
    dev: &WirelessBatteryDevice,
    loc: UiLocale,
    ui_tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        dev.kind.icon_name(),
        "battery-good-symbolic",
    ]));
    icon.set_pixel_size(16);
    icon.set_valign(gtk4::Align::Center);
    top.append(&icon);

    let name_lbl = gtk4::Label::new(Some(&dev.name));
    name_lbl.add_css_class("nyx-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_xalign(0.0);
    name_lbl.set_hexpand(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_lbl.set_max_width_chars(24);
    name_lbl.set_tooltip_text(Some(&dev.name));
    top.append(&name_lbl);

    if let Some(pct) = dev.percent {
        if let Some(badge_txt) = wireless_charging_badge_label(dev.charging_state, loc) {
            let badge = gtk4::Label::new(Some(badge_txt));
            badge.add_css_class("nyx-keycap");
            badge.set_valign(gtk4::Align::Center);
            top.append(&badge);
        }

        let pct_lbl = gtk4::Label::new(Some(&format!("{pct}%")));
        pct_lbl.add_css_class("nyx-tabular");
        pct_lbl.add_css_class("nyx-telemetry-value");
        pct_lbl.set_valign(gtk4::Align::Center);
        if pct <= 10 {
            pct_lbl.add_css_class("nyx-caption");
            pct_lbl.add_css_class("error");
        } else if pct <= 20 {
            pct_lbl.add_css_class("nyx-badge-warn");
        }
        top.append(&pct_lbl);
        row.append(&top);

        let bar = gtk4::ProgressBar::new();
        bar.set_fraction(f64::from(pct.min(100)) / 100.0);
        bar.set_hexpand(true);
        row.append(&bar);
    } else if dev.needs_udev_permission {
        let perm_btn = gtk4::Button::with_label(tr(
            loc,
            "需要权限 · 一键授权",
            "Needs Access · Fix",
        ));
        perm_btn.add_css_class("nyx-action-btn");
        perm_btn.add_css_class("nyx-caps-banner");
        perm_btn.set_cursor_from_name(Some("pointer"));
        perm_btn.set_valign(gtk4::Align::Center);
        let perm_tip = tr(
            loc,
            "前往 Studio 一键安装外设读取权限规则",
            "Open Studio to grant peripheral access",
        );
        perm_btn.set_tooltip_text(Some(perm_tip));
        perm_btn.update_property(&[gtk4::accessible::Property::Label(perm_tip)]);
        {
            let tx = ui_tx.clone();
            perm_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::PerformanceGaming)),
                    action: SurfaceAction::Open,
                });
            });
        }
        top.append(&perm_btn);
        row.append(&top);
    } else {
        let unk_lbl = gtk4::Label::new(Some("--%"));
        unk_lbl.add_css_class("nyx-caption");
        unk_lbl.add_css_class("nyx-tabular");
        unk_lbl.set_valign(gtk4::Align::Center);
        top.append(&unk_lbl);
        row.append(&top);
    }

    row
}

#[cfg(test)]
mod tests {
    use gtk4::prelude::*;
    use selandia_design::validate_single_language_copy;
    use selandia_ipc::UiLocale;
    use selandia_sys::{
        BluetoothDeviceInfo, NetworkStatus, StateStore, UserDesktopState, WirelessBatteryDevice,
        WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
    };
    use tokio::sync::mpsc;

    use crate::state::ShellModel;

    use super::{
        QuickDeckSurface, compute_wireless_batteries_signature, format_bluetooth_device_row,
        format_bluetooth_tile_subtitle, format_wifi_tile_subtitle, step_ring_index,
    };

    #[test]
    fn quick_deck_horizontal_bento_stepping_wraps_two_column_rows() {
        assert_eq!(step_ring_index(None, 0, 1), None);
        assert_eq!(step_ring_index(Some(0), 2, 1), Some(1));
        assert_eq!(step_ring_index(Some(1), 2, 1), Some(0));
        assert_eq!(step_ring_index(Some(0), 2, -1), Some(1));
        assert_eq!(step_ring_index(Some(3), 4, 1), Some(0));
    }

    #[test]
    fn quick_deck_toggle_tile_and_device_row_formatting_obeys_locale() {
        assert_eq!(
            format_wifi_tile_subtitle(None, UiLocale::ZhCn),
            "正在检测…"
        );
        assert_eq!(
            format_wifi_tile_subtitle(None, UiLocale::EnUs),
            "Detecting…"
        );
        let wired = NetworkStatus {
            nm_state: 70,
            connected: true,
            connectivity: 4,
            primary_connection_type: "802-3-ethernet".to_string(),
            wifi_enabled: true,
            wifi_hardware_enabled: true,
            active_ssid: None,
            vpn_active: false,
            active_vpn_names: Vec::new(),
        };
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wired), UiLocale::ZhCn),
            "有线网络在线"
        );
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wired), UiLocale::EnUs),
            "Wired Connected"
        );

        let dev = BluetoothDeviceInfo {
            object_path: "/org/bluez/hci0/dev_AA".to_string(),
            address: "AA:BB:CC:DD:EE:FF".to_string(),
            name: "WH-1000XM5".to_string(),
            icon: "audio-headphones".to_string(),
            paired: true,
            trusted: true,
            connected: true,
            battery_percent: Some(85),
        };
        assert_eq!(
            format_bluetooth_tile_subtitle(true, std::slice::from_ref(&dev), UiLocale::ZhCn),
            "WH-1000XM5 · 85%"
        );
        assert_eq!(
            format_bluetooth_tile_subtitle(false, &[], UiLocale::ZhCn),
            "已关闭"
        );
        let zh_row = format_bluetooth_device_row(&dev, UiLocale::ZhCn);
        let en_row = format_bluetooth_device_row(&dev, UiLocale::EnUs);
        assert_eq!(zh_row, "● WH-1000XM5 · 电量 85%");
        assert_eq!(en_row, "● WH-1000XM5 · 85%");
        assert_eq!(
            validate_single_language_copy(
                UiLocale::ZhCn,
                &format_wifi_tile_subtitle(None, UiLocale::ZhCn)
            ),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(
                UiLocale::ZhCn,
                &format_bluetooth_tile_subtitle(false, &[], UiLocale::ZhCn)
            ),
            Ok(())
        );
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en_row), Ok(()));
    }

    #[test]
    fn wireless_batteries_card_visibility_sig_locale_and_copy_purity() {
        let charging = WirelessBatteryDevice {
            id: "dev-1".to_string(),
            name: "Razer DeathAdder V3 HyperSpeed".to_string(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::RazerHidraw,
            percent: Some(82),
            charging_state: WirelessChargingState::Charging,
            needs_udev_permission: false,
            dev_path: Some("/dev/hidraw2".to_string()),
            vid_pid: Some("1532:00b2".to_string()),
            mac_address: None,
        };
        let perm_needed = WirelessBatteryDevice {
            id: "dev-2".to_string(),
            name: "Razer Viper V3 Pro".to_string(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::RazerHidraw,
            percent: None,
            charging_state: WirelessChargingState::Unknown,
            needs_udev_permission: true,
            dev_path: Some("/dev/hidraw3".to_string()),
            vid_pid: Some("1532:00c1".to_string()),
            mac_address: None,
        };

        let s1 = compute_wireless_batteries_signature(
            &[charging.clone(), perm_needed.clone()],
            UiLocale::ZhCn,
        );
        let s2 = compute_wireless_batteries_signature(
            &[charging.clone(), perm_needed.clone()],
            UiLocale::ZhCn,
        );
        let s3 = compute_wireless_batteries_signature(
            &[charging.clone(), perm_needed.clone()],
            UiLocale::EnUs,
        );
        assert_eq!(s1, s2);
        assert_ne!(s1, s3);

        crate::run_on_gtk_test_thread(|| {
            if gtk4::init().is_err() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("com.selandianyx.Shell.QuickDeckWirelessUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = StateStore::open_in_memory().unwrap();
            let mut model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let deck = QuickDeckSurface::new(&app, &model, ui_tx);

            // Hidden when empty.
            assert!(!deck.wireless_card.property::<bool>("visible"));

            // Visible and renders rows when populated.
            model.wireless_batteries.devices = vec![charging, perm_needed];
            deck.sync_from_model(&model);
            assert!(deck.wireless_card.property::<bool>("visible"));
            assert_eq!(deck.wireless_title.text().as_str(), "无线外设电量");
            assert_eq!(deck.wireless_manage_btn.label().as_deref(), Some("管理"));

            let first_row_before = deck.wireless_list_box.first_child().unwrap();
            // Unchanged sync must NOT churn child widgets!
            deck.sync_from_model(&model);
            let first_row_after = deck.wireless_list_box.first_child().unwrap();
            assert_eq!(first_row_before, first_row_after);

            // Dynamic names carry `nyx-user-content`, and switching locale refreshes all labels.
            model.snapshot.locale = UiLocale::EnUs;
            deck.sync_from_model(&model);
            assert_eq!(deck.wireless_title.text().as_str(), "Wireless Batteries");
            assert_eq!(deck.wireless_manage_btn.label().as_deref(), Some("Manage"));
            let en_pairs = crate::surfaces::collect_widget_copy_strings(&deck.wireless_card);
            assert!(!en_pairs.is_empty());
            for (ctx, txt) in en_pairs {
                assert_eq!(
                    validate_single_language_copy(UiLocale::EnUs, &txt),
                    Ok(()),
                    "invalid EnUs copy at {ctx}: {txt:?}"
                );
            }

            model.snapshot.locale = UiLocale::ZhCn;
            deck.sync_from_model(&model);
            let zh_pairs = crate::surfaces::collect_widget_copy_strings(&deck.wireless_card);
            assert!(!zh_pairs.is_empty());
            for (ctx, txt) in zh_pairs {
                assert_eq!(
                    validate_single_language_copy(UiLocale::ZhCn, &txt),
                    Ok(()),
                    "invalid ZhCn copy at {ctx}: {txt:?}"
                );
            }
        });
    }
}
