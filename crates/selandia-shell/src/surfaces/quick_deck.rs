//! Surface 2: `Quick Control Deck` (`namespace = "selandia-deck"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `384px` wide edge-anchored bento control deck next to Nyx Rail (`8px` margin, `16px` inner
//! `GtkRevealer` shadow margin, `PropagationPhase::Capture` `Esc` to close + `Tab`/arrow navigation
//! across sliders & bento buttons, 100% single-language `ZhCn`/`EnUs` copy).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{
    DockEdge, MediaCommand, PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
use selandia_sys::MprisPlaybackStatus;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, clear_box_children, init_layer_window,
    install_reliable_focus_grab, trigger_reliable_focus_grab,
};

pub struct QuickDeckSurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    brand_label: gtk4::Label,
    uptime_label: gtk4::Label,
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
    wifi_title: gtk4::Label,
    wifi_subtitle: gtk4::Label,
    wifi_expand_btn: gtk4::Button,
    wifi_revealer: gtk4::Revealer,
    wifi_list_box: gtk4::Box,
    bt_card: gtk4::Box,
    bt_title: gtk4::Label,
    bt_subtitle: gtk4::Label,
    bt_expand_btn: gtk4::Button,
    bt_revealer: gtk4::Revealer,
    bt_list_box: gtk4::Box,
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
    telemetry_cpu_label: gtk4::Label,
    telemetry_gpu_label: gtk4::Label,
    telemetry_mem_label: gtk4::Label,
    suppress_slider_signals: Rc<Cell<bool>>,
    pending_focus: Rc<Cell<bool>>,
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
        revealer.set_transition_type(transition_for_edge(model.snapshot.rail_edge));
        revealer.set_transition_duration(150);
        revealer.set_reveal_child(true);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        card.add_css_class("nyx-quick-deck");
        card.set_size_request(384, -1);
        card.set_margin_top(16);
        card.set_margin_bottom(16);
        card.set_margin_start(16);
        card.set_margin_end(16);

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

        header_row.append(&studio_btn);
        header_row.append(&lock_btn);
        header_row.append(&pwr_btn);
        card.append(&header_row);

        // ---------------------------------------------------------------------
        // 2. Tactile Volume & Brightness Sliders + Inline Expanders
        // ---------------------------------------------------------------------
        let sliders_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        sliders_card.add_css_class("nyx-bento-card");

        let vol_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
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
            overamp_btn.connect_clicked(move |btn| {
                let next = !btn.has_css_class("active");
                scale_ref.set_range(0.0, if next { 150.0 } else { 100.0 });
                let _ = tx.send(UiEvent::SetOveramp(next));
            });
        }

        let sink_expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        sink_expand_btn.add_css_class("nyx-icon-btn");
        let sink_revealer = gtk4::Revealer::new();
        sink_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        sink_revealer.set_reveal_child(false);
        let sink_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        sink_revealer.set_child(Some(&sink_list_box));
        {
            let rev = sink_revealer.clone();
            sink_expand_btn.connect_clicked(move |_| {
                rev.set_reveal_child(!rev.reveals_child());
            });
        }

        vol_row.append(&vol_mute_btn);
        vol_row.append(&vol_scale);
        vol_row.append(&vol_value_label);
        vol_row.append(&overamp_btn);
        vol_row.append(&sink_expand_btn);
        sliders_card.append(&vol_row);
        sliders_card.append(&sink_revealer);

        let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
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
        bento_grid.set_column_spacing(8);
        bento_grid.set_row_spacing(8);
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
        let wifi_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        wifi_list_box.add_css_class("nyx-bento-card");
        wifi_revealer.set_child(Some(&wifi_list_box));
        {
            let rev = wifi_revealer.clone();
            let tx = ui_tx.clone();
            wifi_expand_btn.connect_clicked(move |_| {
                let next = !rev.reveals_child();
                rev.set_reveal_child(next);
                if next {
                    let _ = tx.send(UiEvent::RefreshWifiScan);
                }
            });
        }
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
        let bt_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        bt_list_box.add_css_class("nyx-bento-card");
        bt_revealer.set_child(Some(&bt_list_box));
        {
            let rev = bt_revealer.clone();
            let tx = ui_tx.clone();
            bt_expand_btn.connect_clicked(move |_| {
                let next = !rev.reveals_child();
                rev.set_reveal_child(next);
                if next {
                    let _ = tx.send(UiEvent::RefreshBluetooth);
                }
            });
        }
        bt_card.append(&bt_toggle_btn);
        bt_card.append(&bt_expand_btn);
        bento_grid.attach(&bt_card, 1, 0, 1, 1);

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
        // 4. 4-Stage `PerfMode` Segmented Pills Strip
        // ---------------------------------------------------------------------
        let perf_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        perf_strip.set_homogeneous(true);
        let perf_stage_btns = PerfMode::ALL.map(|mode| {
            let b = gtk4::Button::with_label(mode.label(loc));
            b.add_css_class("nyx-perf-pill");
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
        let mpris_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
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
        // 6. Live CPU + Intel Arc B580 Telemetry Footer
        // ---------------------------------------------------------------------
        let tele_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        tele_card.add_css_class("nyx-preview-pane");
        let telemetry_cpu_label = gtk4::Label::new(None);
        telemetry_cpu_label.add_css_class("nyx-telemetry-value");
        telemetry_cpu_label.add_css_class("nyx-caption");
        telemetry_cpu_label.set_halign(gtk4::Align::Start);

        let telemetry_gpu_label = gtk4::Label::new(None);
        telemetry_gpu_label.add_css_class("nyx-telemetry-value");
        telemetry_gpu_label.add_css_class("nyx-caption");
        telemetry_gpu_label.set_halign(gtk4::Align::Start);

        let telemetry_mem_label = gtk4::Label::new(None);
        telemetry_mem_label.add_css_class("nyx-telemetry-value");
        telemetry_mem_label.add_css_class("nyx-caption");
        telemetry_mem_label.set_halign(gtk4::Align::Start);

        tele_card.append(&telemetry_cpu_label);
        tele_card.append(&telemetry_gpu_label);
        tele_card.append(&telemetry_mem_label);
        card.append(&tele_card);

        revealer.set_child(Some(&card));
        window.set_child(Some(&revealer));

        install_reliable_focus_grab(&window, &vol_scale, &pending_focus);

        // Capture-phase keyboard navigation across sliders & bento buttons + Escape to close
        let focus_ring: Vec<gtk4::Widget> = vec![
            vol_scale.clone().upcast(),
            vol_mute_btn.clone().upcast(),
            overamp_btn.clone().upcast(),
            sink_expand_btn.clone().upcast(),
            bright_scale.clone().upcast(),
            night_light_btn.clone().upcast(),
            wifi_toggle_btn.upcast(),
            wifi_expand_btn.clone().upcast(),
            bt_toggle_btn.upcast(),
            bt_expand_btn.clone().upcast(),
            dnd_card.clone().upcast(),
            awake_card.clone().upcast(),
            perf_auto_btn.clone().upcast(),
            arch_cycle_btn.clone().upcast(),
            polarity_btn.clone().upcast(),
            perf_stage_btns[0].clone().upcast(),
            perf_stage_btns[1].clone().upcast(),
            perf_stage_btns[2].clone().upcast(),
            perf_stage_btns[3].clone().upcast(),
            mpris_prev_btn.clone().upcast(),
            mpris_play_btn.clone().upcast(),
            mpris_next_btn.clone().upcast(),
            studio_btn.clone().upcast(),
            lock_btn.clone().upcast(),
            pwr_btn.clone().upcast(),
        ];

        {
            let win_ref = window.clone();
            let vs = vol_scale.clone();
            let bs = bright_scale.clone();
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
                let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);

                if keyval == gdk4::Key::Escape {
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
                    step_focus_ring(&win_ref, &focus_ring, if backward { -1 } else { 1 });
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
                            let _ = tx.send(UiEvent::StepBrightness(delta));
                            return glib::Propagation::Stop;
                        }
                    }
                    step_focus_ring(&win_ref, &focus_ring, if delta > 0 { 1 } else { -1 });
                    return glib::Propagation::Stop;
                }

                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        let surface = Self {
            window,
            revealer,
            brand_label,
            uptime_label,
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
            wifi_title,
            wifi_subtitle,
            wifi_expand_btn,
            wifi_revealer,
            wifi_list_box,
            bt_card,
            bt_title,
            bt_subtitle,
            bt_expand_btn,
            bt_revealer,
            bt_list_box,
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
            telemetry_cpu_label,
            telemetry_gpu_label,
            telemetry_mem_label,
            suppress_slider_signals,
            pending_focus,
            ui_tx,
        };
        surface.sync_from_model(model);
        surface
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.vol_scale, &self.pending_focus);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.revealer
            .set_transition_type(transition_for_edge(model.snapshot.rail_edge));
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::QuickDeck);
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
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

        // Tooltips & static titles
        self.studio_btn.set_tooltip_text(Some(tr(
            loc,
            "打开 Selandia Studio 设置 (Mod+I)",
            "Open Selandia Studio (Mod+I)",
        )));
        self.lock_btn.set_tooltip_text(Some(tr(
            loc,
            "立即锁定屏幕 (Mod+L)",
            "Lock Screen (Mod+L)",
        )));
        self.pwr_btn
            .set_tooltip_text(Some(tr(loc, "电源控制面板", "Power Menu")));
        self.overamp_btn.set_tooltip_text(Some(tr(
            loc,
            "切换 150% 超幅音量上限",
            "Toggle 150% Overamp Limit",
        )));
        self.sink_expand_btn.set_tooltip_text(Some(tr(
            loc,
            "展开音频输出设备",
            "Audio Output Devices",
        )));
        self.night_light_btn.set_tooltip_text(Some(tr(
            loc,
            "切换 4200K 硬件护眼夜览",
            "Toggle 4200K Night Light",
        )));
        self.wifi_title.set_text(tr(loc, "无线网络", "Wi-Fi"));
        self.wifi_expand_btn.set_tooltip_text(Some(tr(
            loc,
            "扫描并选择 Wi-Fi 热点",
            "Scan Wi-Fi Networks",
        )));
        self.bt_title.set_text(tr(loc, "蓝牙设备", "Bluetooth"));
        self.bt_expand_btn.set_tooltip_text(Some(tr(
            loc,
            "查看已配对蓝牙外设",
            "Paired Bluetooth Devices",
        )));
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
        self.mpris_prev_btn
            .set_tooltip_text(Some(tr(loc, "上一曲", "Previous Track")));
        self.mpris_play_btn
            .set_tooltip_text(Some(tr(loc, "播放或暂停", "Play / Pause")));
        self.mpris_next_btn
            .set_tooltip_text(Some(tr(loc, "下一曲", "Next Track")));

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
        self.suppress_slider_signals.set(false);

        self.vol_value_label
            .set_text(&format!("{}%", model.snapshot.audio_volume_percent));
        self.vol_mute_btn
            .set_icon_name(if model.snapshot.audio_muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
        set_active_class(&self.overamp_btn, model.audio.overamp_enabled);

        self.bright_value_label
            .set_text(&format!("{}%", model.snapshot.brightness_percent));
        set_active_class(&self.night_light_btn, model.night_light_enabled);
        let nl_lbl = match loc {
            UiLocale::ZhCn => format!("{}K 夜览", model.night_light_kelvin),
            UiLocale::EnUs => format!("{}K Warm", model.night_light_kelvin),
        };
        self.night_light_btn.set_label(&nl_lbl);

        // Rebuild inline PipeWire sink picker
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
                let row_btn = gtk4::Button::with_label(&format!(
                    "{}{} ({}%)",
                    if sink.is_default { "● " } else { "○ " },
                    sink.description,
                    sink.volume_percent
                ));
                row_btn.add_css_class("nyx-action-btn");
                set_active_class(&row_btn, sink.is_default);
                let name = sink.name.clone();
                let tx = self.ui_tx.clone();
                row_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::SelectSink(name.clone()));
                });
                self.sink_list_box.append(&row_btn);
            }
        }

        // Wi-Fi card & inline SSID list
        let wifi_on = model
            .network_status
            .as_ref()
            .is_none_or(|s| s.wifi_enabled);
        set_active_class(&self.wifi_card, wifi_on);
        let wifi_sub = match &model.network_status {
            Some(st) if !st.wifi_enabled => tr(loc, "无线已关闭", "Wi-Fi Off").to_string(),
            Some(st) => st.active_ssid.clone().unwrap_or_else(|| {
                if st.connected {
                    tr(loc, "有线网络在线", "Wired Connected").into()
                } else {
                    tr(loc, "未连接", "Disconnected").into()
                }
            }),
            None => tr(loc, "有线网络就绪", "Ethernet Ready").to_string(),
        };
        self.wifi_subtitle.set_text(&wifi_sub);

        clear_box_children(&self.wifi_list_box);
        if model.wifi_aps.is_empty() {
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "暂无扫描热点 · 点击展开重新扫描",
                "No access points found",
            )));
            lbl.add_css_class("nyx-caption");
            self.wifi_list_box.append(&lbl);
        } else {
            for ap in model.wifi_aps.iter().take(6) {
                let b = gtk4::Button::with_label(&format!(
                    "{}{} · {}%",
                    if ap.active { "● " } else { "" },
                    ap.ssid,
                    ap.signal_percent
                ));
                b.add_css_class("nyx-action-btn");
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

        // Bluetooth card & inline paired device list
        let bt_on = model
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.powered);
        set_active_class(&self.bt_card, bt_on);
        let bt_sub = if let Some(dev) = model.bluetooth.devices.iter().find(|d| d.connected) {
            match dev.battery_percent {
                Some(bat) => format!("{} · {bat}%", dev.name),
                None => dev.name.clone(),
            }
        } else if bt_on {
            tr(loc, "已开启 · 未连接", "On · Idle").to_string()
        } else {
            tr(loc, "已关闭", "Off").to_string()
        };
        self.bt_subtitle.set_text(&bt_sub);

        clear_box_children(&self.bt_list_box);
        if model.bluetooth.devices.is_empty() {
            let lbl = gtk4::Label::new(Some(tr(
                loc,
                "无已配对蓝牙外设",
                "No paired Bluetooth devices",
            )));
            lbl.add_css_class("nyx-caption");
            self.bt_list_box.append(&lbl);
        } else {
            for dev in model.bluetooth.devices.iter().take(6) {
                let bat_suffix = dev
                    .battery_percent
                    .map(|p| match loc {
                        UiLocale::ZhCn => format!(" · 电量 {p}%"),
                        UiLocale::EnUs => format!(" · {p}%"),
                    })
                    .unwrap_or_default();
                let b = gtk4::Button::with_label(&format!(
                    "{}{}{}",
                    if dev.connected { "● " } else { "○ " },
                    dev.name,
                    bat_suffix
                ));
                b.add_css_class("nyx-action-btn");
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
        self.archetype_subtitle.set_text(&format!(
            "{} · {}px",
            model.theme.corner_profile.label(loc),
            model.theme.geometry.rail_width_px
        ));
        self.polarity_btn.set_label(model.theme.mode.label(loc));
        set_active_class(&self.polarity_btn, !model.snapshot.dark_mode);

        // MPRIS card
        let _ = &self.mpris_card;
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
                .set_text(tr(loc, "MPRIS 媒体总线就绪", "MPRIS Bus Ready"));
            self.mpris_play_btn
                .set_icon_name("media-playback-start-symbolic");
        }

        // Hardware Telemetry footer (compact attached units so `ZhCn` & `EnUs` pass strict validation!)
        if let Some(ref tele) = model.telemetry {
            let cpu_temp = tele
                .cpu
                .package_temp_c
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "--°C".into());
            self.telemetry_cpu_label.set_text(&format!(
                "CPU {:02.0}% · {} · {}MHz",
                tele.cpu.usage_percent, cpu_temp, tele.cpu.cur_freq_mhz
            ));

            if let Some(gpu) = tele.primary_gpu() {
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
                let gpu_txt = match loc {
                    UiLocale::ZhCn => format!(
                        "GPU {:02.0}% · 显存 {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                    UiLocale::EnUs => format!(
                        "{} {:02.0}% · VRAM {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.info.model_name,
                        gpu.busy_percent,
                        vram_used_gib,
                        vram_tot_gib,
                        watts,
                        gtemp
                    ),
                };
                self.telemetry_gpu_label.set_text(&gpu_txt);
            } else {
                self.telemetry_gpu_label.set_text(tr(
                    loc,
                    "Intel Arc B580 · --% · 显存 --GiB / --GiB · --W",
                    "Intel Arc B580 · --% · VRAM --GiB / --GiB · --W",
                ));
            }

            let ram_used_gib = (tele.memory.used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let ram_tot_gib = (tele.memory.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let mem_txt = match loc {
                UiLocale::ZhCn => format!(
                    "DDR5 内存 {:02.0}% · {:.1}GiB / {:.1}GiB",
                    tele.memory.usage_percent, ram_used_gib, ram_tot_gib
                ),
                UiLocale::EnUs => format!(
                    "DDR5 RAM {:02.0}% · {:.1}GiB / {:.1}GiB",
                    tele.memory.usage_percent, ram_used_gib, ram_tot_gib
                ),
            };
            self.telemetry_mem_label.set_text(&mem_txt);
        } else {
            self.telemetry_cpu_label.set_text(tr(
                loc,
                "CPU 负载 · --% · --°C · --MHz",
                "CPU Load · --% · --°C · --MHz",
            ));
            self.telemetry_gpu_label.set_text(tr(
                loc,
                "Intel Arc B580 · --% · 显存 --GiB / --GiB · --W",
                "Intel Arc B580 · --% · VRAM --GiB / --GiB · --W",
            ));
            self.telemetry_mem_label.set_text(tr(
                loc,
                "DDR5 内存 · --% · --GiB / --GiB",
                "DDR5 RAM · --% · --GiB / --GiB",
            ));
        }
    }

    pub fn collapse_expanders(&self) {
        self.sink_revealer.set_reveal_child(false);
        self.wifi_revealer.set_reveal_child(false);
        self.bt_revealer.set_reveal_child(false);
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        keyval == 0xff1b
    }
}

const fn transition_for_edge(edge: DockEdge) -> gtk4::RevealerTransitionType {
    match edge {
        DockEdge::Left => gtk4::RevealerTransitionType::SlideRight,
        DockEdge::Right => gtk4::RevealerTransitionType::SlideLeft,
        DockEdge::Top => gtk4::RevealerTransitionType::SlideDown,
        DockEdge::Bottom => gtk4::RevealerTransitionType::SlideUp,
    }
}

fn step_focus_ring(window: &gtk4::ApplicationWindow, ring: &[gtk4::Widget], delta: i32) {
    let visible: Vec<&gtk4::Widget> = ring
        .iter()
        .filter(|w| w.is_visible() && w.is_sensitive())
        .collect();
    if visible.is_empty() {
        return;
    }
    let cur_pos = GtkWindowExt::focus(window).and_then(|cur| {
        visible
            .iter()
            .position(|w| **w == cur || cur.is_ancestor(*w) || w.is_ancestor(&cur))
    });
    let next_idx = match cur_pos {
        Some(i) => (i as i32 + delta).rem_euclid(visible.len() as i32) as usize,
        None => 0,
    };
    let _ = visible[next_idx].grab_focus();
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

fn set_active_class(widget: &impl IsA<gtk4::Widget>, active: bool) {
    if active {
        widget.as_ref().add_css_class("active");
    } else {
        widget.as_ref().remove_css_class("active");
    }
}
