//! Surface 2: `Quick Control Deck` (`namespace = "selandia-deck"`, `Layer::Overlay`, `KeyboardMode::OnDemand`).
//!
//! `384px` wide edge-anchored bento control deck next to Nyx Rail (`8px` margin, `16px` inner
//! `GtkRevealer` shadow margin so Vulkan/NGL never clips shadows, `Esc` closes):
//! - Header (`Selandia Nyx`, live tabular uptime, quick buttons for `Studio`, `Lock`, `Power`)
//! - Tactile Volume Slider (`100%/150%` overamp + inline sink expander) & Brightness Slider (inline `4200K` Night Light)
//! - 2×3 Bento Tiles (`Wi-Fi` + SSID expander, `Bluetooth` + device expander, 4-stage `PerfMode` + `AUTO`,
//!   `勿扰 Focus`, `常亮 Awake`, `Live Archetype & Dark/Light Cycle`)
//! - MPRIS Media Player Card
//! - On-demand Core Ultra 7 + Intel Arc B580 (`xe`) Telemetry Strip (0% idle CPU when closed!).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::CornerProfile;
use selandia_ipc::{MediaCommand, PerfMode, ShellSurface, StudioTab, SurfaceAction};
use selandia_sys::MprisPlaybackStatus;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{PowerActionKind, ShellModel, UiEvent};
use crate::surfaces::{anchor_flyout_beside_rail, clear_box_children, init_layer_window};

pub struct QuickDeckSurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    uptime_label: gtk4::Label,
    vol_scale: gtk4::Scale,
    vol_value_label: gtk4::Label,
    vol_mute_btn: gtk4::Button,
    overamp_btn: gtk4::Button,
    sink_revealer: gtk4::Revealer,
    sink_list_box: gtk4::Box,
    bright_scale: gtk4::Scale,
    bright_value_label: gtk4::Label,
    night_light_btn: gtk4::Button,
    wifi_card: gtk4::Box,
    wifi_subtitle: gtk4::Label,
    wifi_revealer: gtk4::Revealer,
    wifi_list_box: gtk4::Box,
    bt_card: gtk4::Box,
    bt_subtitle: gtk4::Label,
    bt_revealer: gtk4::Revealer,
    bt_list_box: gtk4::Box,
    perf_subtitle: gtk4::Label,
    perf_auto_btn: gtk4::Button,
    perf_stage_btns: [gtk4::Button; 4],
    dnd_card: gtk4::Button,
    dnd_subtitle: gtk4::Label,
    awake_card: gtk4::Button,
    awake_subtitle: gtk4::Label,
    archetype_card: gtk4::Box,
    archetype_subtitle: gtk4::Label,
    polarity_btn: gtk4::Button,
    mpris_card: gtk4::Box,
    mpris_title: gtk4::Label,
    mpris_artist: gtk4::Label,
    mpris_play_btn: gtk4::Button,
    telemetry_cpu_label: gtk4::Label,
    telemetry_gpu_label: gtk4::Label,
    telemetry_mem_label: gtk4::Label,
    suppress_slider_signals: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl QuickDeckSurface {
    pub fn new(app: &gtk4::Application, model: &ShellModel, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("Selandia Quick Control Deck"));
        init_layer_window(&window, "selandia-deck", Layer::Overlay, KeyboardMode::OnDemand);
        anchor_flyout_beside_rail(&window, model.snapshot.rail_edge, false);

        // Escape key closes Quick Control Deck cleanly
        {
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
                if keyval == gdk4::Key::Escape {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::QuickDeck,
                        action: SurfaceAction::Close,
                    });
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::SlideRight);
        revealer.set_transition_duration(150);
        revealer.set_reveal_child(true);

        // Inner shadow headroom (`margin = 16px`) inside `GtkRevealer` so Vulkan/NGL never clips shadows!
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
        let brand_lbl = gtk4::Label::new(Some("Selandia Nyx · 夜序控制舱"));
        brand_lbl.add_css_class("nyx-section-title");
        brand_lbl.set_halign(gtk4::Align::Start);
        let uptime_label = gtk4::Label::new(Some("运行 00:00 · Niri 26.04"));
        uptime_label.add_css_class("nyx-caption");
        uptime_label.add_css_class("nyx-tabular");
        uptime_label.set_halign(gtk4::Align::Start);
        title_col.append(&brand_lbl);
        title_col.append(&uptime_label);
        header_row.append(&title_col);

        let studio_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        studio_btn.add_css_class("nyx-action-btn");
        studio_btn.set_tooltip_text(Some("6域空间设置工坊 Selandia Studio (Mod+I)"));
        {
            let tx = ui_tx.clone();
            studio_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::QuickDeck,
                    action: SurfaceAction::Close,
                });
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::Studio(Some(StudioTab::VisualThemes)),
                    action: SurfaceAction::Open,
                });
            });
        }

        let lock_btn = gtk4::Button::from_icon_name("system-lock-screen-symbolic");
        lock_btn.add_css_class("nyx-action-btn");
        lock_btn.set_tooltip_text(Some("立即锁屏 (Mod+L)"));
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
        pwr_btn.set_tooltip_text(Some("电源控制面板"));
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

        // Volume row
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
        overamp_btn.set_tooltip_text(Some("切换 150% 超幅音量上限"));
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
        sink_expand_btn.set_tooltip_text(Some("展开音频输出设备路由"));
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

        // Brightness row + inline `4200K` Night Light toggle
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

        let night_light_btn = gtk4::Button::with_label("4200K 夜览");
        night_light_btn.add_css_class("nyx-chip");
        night_light_btn.set_tooltip_text(Some("切换 4200K 硬件伽马护眼夜览 (zwlr-gamma-control-v1)"));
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

        // Tile (0,0): Wi-Fi + inline SSID expander
        let wifi_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        wifi_card.add_css_class("nyx-bento-card");
        let wifi_toggle_btn = gtk4::Button::new();
        wifi_toggle_btn.add_css_class("nyx-icon-btn");
        wifi_toggle_btn.set_hexpand(true);
        let wifi_txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let wifi_title = gtk4::Label::new(Some("无线网络 Wi-Fi"));
        wifi_title.set_halign(gtk4::Align::Start);
        let wifi_subtitle = gtk4::Label::new(Some("已连接"));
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

        // Tile (1,0): Bluetooth + inline device expander
        let bt_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        bt_card.add_css_class("nyx-bento-card");
        let bt_toggle_btn = gtk4::Button::new();
        bt_toggle_btn.add_css_class("nyx-icon-btn");
        bt_toggle_btn.set_hexpand(true);
        let bt_txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let bt_title = gtk4::Label::new(Some("蓝牙 Bluetooth"));
        bt_title.set_halign(gtk4::Align::Start);
        let bt_subtitle = gtk4::Label::new(Some("就绪"));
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

        // Tile (0,1): Focus DND (`勿扰模式`)
        let (dnd_card, dnd_subtitle) = build_simple_bento_button("勿扰 Focus", "允许横幅提醒");
        {
            let tx = ui_tx.clone();
            dnd_card.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }
        bento_grid.attach(&dnd_card, 0, 1, 1, 1);

        // Tile (1,1): Stay Awake (`常亮 Awake`)
        let (awake_card, awake_subtitle) = build_simple_bento_button("常亮 Awake", "遵循空闲策略");
        {
            let tx = ui_tx.clone();
            awake_card.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleIdleInhibit);
            });
        }
        bento_grid.attach(&awake_card, 1, 1, 1, 1);

        // Tile (0,2): Performance Summary + AUTO toggle
        let perf_tile = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        perf_tile.add_css_class("nyx-bento-card");
        let perf_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        perf_col.set_hexpand(true);
        let perf_hdr = gtk4::Label::new(Some("性能引擎 Perf"));
        perf_hdr.set_halign(gtk4::Align::Start);
        let perf_subtitle = gtk4::Label::new(Some("平衡 Balanced"));
        perf_subtitle.add_css_class("nyx-caption");
        perf_subtitle.set_halign(gtk4::Align::Start);
        perf_col.append(&perf_hdr);
        perf_col.append(&perf_subtitle);

        let perf_auto_btn = gtk4::Button::with_label("AUTO");
        perf_auto_btn.add_css_class("nyx-chip");
        perf_auto_btn.set_valign(gtk4::Align::Center);
        perf_auto_btn.set_tooltip_text(Some("窗口焦点自动游戏提频与低延迟音频"));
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
        arch_cycle_btn.set_tooltip_text(Some("实时切换三大结构原型 (Crisp 48px / Tactile 52px / Chamfer 44px)"));
        let arch_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let arch_title = gtk4::Label::new(Some("架构原型"));
        arch_title.set_halign(gtk4::Align::Start);
        let archetype_subtitle = gtk4::Label::new(Some("Crisp · 48px"));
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

        let polarity_btn = gtk4::Button::with_label("暗色");
        polarity_btn.add_css_class("nyx-chip");
        polarity_btn.set_valign(gtk4::Align::Center);
        polarity_btn.set_tooltip_text(Some("切换暗色 / 亮色 WCAG AAA 极性"));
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
        let stage_defs = [
            (PerfMode::Eco, "节能 Eco", "eco"),
            (PerfMode::Balanced, "平衡 Bal", "balanced"),
            (PerfMode::Performance, "性能 Perf", "performance"),
            (PerfMode::Gaming, "游戏 Game", "gaming"),
        ];
        let perf_stage_btns = stage_defs.map(|(mode, label, css_cls)| {
            let b = gtk4::Button::with_label(label);
            b.add_css_class("nyx-perf-pill");
            b.set_cursor_from_name(Some("pointer"));
            let tx = ui_tx.clone();
            b.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::SetPerfMode(mode));
            });
            let _ = css_cls;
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
        let mpris_title = gtk4::Label::new(Some("暂无活跃媒体播放"));
        mpris_title.set_halign(gtk4::Align::Start);
        mpris_title.set_ellipsize(pango::EllipsizeMode::End);
        let mpris_artist = gtk4::Label::new(Some("MPRIS 待命"));
        mpris_artist.add_css_class("nyx-caption");
        mpris_artist.set_halign(gtk4::Align::Start);
        mpris_artist.set_ellipsize(pango::EllipsizeMode::End);
        mpris_meta_col.append(&mpris_title);
        mpris_meta_col.append(&mpris_artist);

        let prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        prev_btn.add_css_class("nyx-icon-btn");
        {
            let tx = ui_tx.clone();
            prev_btn.connect_clicked(move |_| {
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
        let next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        next_btn.add_css_class("nyx-icon-btn");
        {
            let tx = ui_tx.clone();
            next_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::Next));
            });
        }

        mpris_card.append(&mpris_icon);
        mpris_card.append(&mpris_meta_col);
        mpris_card.append(&prev_btn);
        mpris_card.append(&mpris_play_btn);
        mpris_card.append(&next_btn);
        card.append(&mpris_card);

        // ---------------------------------------------------------------------
        // 6. Live Core Ultra 7 + Intel Arc B580 Telemetry Footer
        // ---------------------------------------------------------------------
        let tele_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        tele_card.add_css_class("nyx-preview-pane");
        let telemetry_cpu_label =
            gtk4::Label::new(Some("Core Ultra 7 · --% · --°C · ---- MHz"));
        telemetry_cpu_label.add_css_class("nyx-telemetry-value");
        telemetry_cpu_label.add_css_class("nyx-caption");
        telemetry_cpu_label.set_halign(gtk4::Align::Start);

        let telemetry_gpu_label =
            gtk4::Label::new(Some("Intel Arc B580 · --% · VRAM --/-- GiB · --W"));
        telemetry_gpu_label.add_css_class("nyx-telemetry-value");
        telemetry_gpu_label.add_css_class("nyx-caption");
        telemetry_gpu_label.set_halign(gtk4::Align::Start);

        let telemetry_mem_label = gtk4::Label::new(Some("DDR5 内存 · --% · --/-- GiB"));
        telemetry_mem_label.add_css_class("nyx-telemetry-value");
        telemetry_mem_label.add_css_class("nyx-caption");
        telemetry_mem_label.set_halign(gtk4::Align::Start);

        tele_card.append(&telemetry_cpu_label);
        tele_card.append(&telemetry_gpu_label);
        tele_card.append(&telemetry_mem_label);
        card.append(&tele_card);

        revealer.set_child(Some(&card));
        window.set_child(Some(&revealer));

        let surface = Self {
            window,
            revealer,
            uptime_label,
            vol_scale,
            vol_value_label,
            vol_mute_btn,
            overamp_btn,
            sink_revealer,
            sink_list_box,
            bright_scale,
            bright_value_label,
            night_light_btn,
            wifi_card,
            wifi_subtitle,
            wifi_revealer,
            wifi_list_box,
            bt_card,
            bt_subtitle,
            bt_revealer,
            bt_list_box,
            perf_subtitle,
            perf_auto_btn,
            perf_stage_btns,
            dnd_card,
            dnd_subtitle,
            awake_card,
            awake_subtitle,
            archetype_card,
            archetype_subtitle,
            polarity_btn,
            mpris_card,
            mpris_title,
            mpris_artist,
            mpris_play_btn,
            telemetry_cpu_label,
            telemetry_gpu_label,
            telemetry_mem_label,
            suppress_slider_signals,
            ui_tx,
        };
        surface.sync_from_model(model);
        surface
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        anchor_flyout_beside_rail(&self.window, model.snapshot.rail_edge, false);
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let _ = &self.revealer;
        let up_secs = model.started_at.elapsed().as_secs();
        let up_h = up_secs / 3600;
        let up_m = (up_secs % 3600) / 60;
        self.uptime_label.set_text(&format!(
            "会话 {:02}:{:02} · 预设 {}",
            up_h, up_m, model.theme.label_zh
        ));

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
        self.vol_mute_btn.set_icon_name(if model.snapshot.audio_muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        });
        set_active_class(&self.overamp_btn, model.audio.overamp_enabled);

        self.bright_value_label
            .set_text(&format!("{}%", model.snapshot.brightness_percent));
        set_active_class(&self.night_light_btn, model.night_light_enabled);
        self.night_light_btn
            .set_label(&format!("{}K 夜览", model.night_light_kelvin));

        // Rebuild inline PipeWire sink picker
        clear_box_children(&self.sink_list_box);
        if model.audio.sinks.is_empty() {
            let empty = gtk4::Label::new(Some("默认输出通道 (@DEFAULT_SINK@)"));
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
            Some(st) if !st.wifi_enabled => "无线已关闭".to_string(),
            Some(st) => st
                .active_ssid
                .clone()
                .unwrap_or_else(|| if st.connected { "有线/在线".into() } else { "未连接".into() }),
            None => "以太网就绪".to_string(),
        };
        self.wifi_subtitle.set_text(&wifi_sub);

        clear_box_children(&self.wifi_list_box);
        if model.wifi_aps.is_empty() {
            let lbl = gtk4::Label::new(Some("暂无扫描热点 · 点击刷新重试"));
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
            "已开启 · 无连接".to_string()
        } else {
            "已关闭".to_string()
        };
        self.bt_subtitle.set_text(&bt_sub);

        clear_box_children(&self.bt_list_box);
        if model.bluetooth.devices.is_empty() {
            let lbl = gtk4::Label::new(Some("无已配对蓝牙外设"));
            lbl.add_css_class("nyx-caption");
            self.bt_list_box.append(&lbl);
        } else {
            for dev in model.bluetooth.devices.iter().take(6) {
                let bat_suffix = dev
                    .battery_percent
                    .map(|p| format!(" · 电量 {p}%"))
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
            "已静默弹窗"
        } else {
            "允许提醒"
        });

        set_active_class(&self.awake_card, model.snapshot.idle_inhibited);
        self.awake_subtitle
            .set_text(if model.snapshot.idle_inhibited {
                "阻止锁屏休眠"
            } else {
                "常规节能计时"
            });

        // Perf pills & AUTO toggle
        set_active_class(&self.perf_auto_btn, model.snapshot.perf_auto);
        let perf_name_zh = match model.snapshot.perf_mode {
            PerfMode::Eco => "节能静音 Eco",
            PerfMode::Balanced => "日常平衡 Balanced",
            PerfMode::Performance => "满血性能 Perf",
            PerfMode::Gaming => "电竞低延迟 Gaming",
        };
        self.perf_subtitle.set_text(perf_name_zh);

        let css_classes = ["eco", "balanced", "performance", "gaming"];
        for (idx, &mode) in PerfMode::ALL.iter().enumerate() {
            let btn = &self.perf_stage_btns[idx];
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
        let arch_name = match model.theme.corner_profile {
            CornerProfile::ArchitecturalCrisp => "Crisp 建筑 · 48px",
            CornerProfile::SoftTactile => "Tactile 触感 · 52px",
            CornerProfile::TechnicalChamfer => "Chamfer 遥测 · 44px",
        };
        let _ = &self.archetype_card;
        self.archetype_subtitle.set_text(arch_name);
        self.polarity_btn
            .set_label(if model.snapshot.dark_mode { "暗色" } else { "亮色" });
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
            self.mpris_title.set_text("暂无活跃媒体播放");
            self.mpris_artist.set_text("MPRIS 媒体总线就绪");
            self.mpris_play_btn
                .set_icon_name("media-playback-start-symbolic");
        }

        // Hardware Telemetry footer (Core Ultra 7 + Intel Arc B580)
        if let Some(ref tele) = model.telemetry {
            let cpu_temp = tele
                .cpu
                .package_temp_c
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "--°C".into());
            self.telemetry_cpu_label.set_text(&format!(
                "CPU {:02.0}% · {} · {:4} MHz ({})",
                tele.cpu.usage_percent,
                cpu_temp,
                tele.cpu.cur_freq_mhz,
                if tele.cpu.scaling_governor.is_empty() {
                    "pstate"
                } else {
                    &tele.cpu.scaling_governor
                }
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
                self.telemetry_gpu_label.set_text(&format!(
                    "{} {:02.0}% · VRAM {:.1}/{:.1}G · {} · {}",
                    gpu.info.model_name, gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                ));
            }

            let ram_used_gib = (tele.memory.used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let ram_tot_gib = (tele.memory.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            self.telemetry_mem_label.set_text(&format!(
                "RAM {:02.0}% · {:.1}/{:.1} GiB",
                tele.memory.usage_percent, ram_used_gib, ram_tot_gib
            ));
        }
    }

    pub fn collapse_expanders(&self) {
        self.sink_revealer.set_reveal_child(false);
        self.wifi_revealer.set_reveal_child(false);
        self.bt_revealer.set_reveal_child(false);
    }
}

fn build_simple_bento_button(title: &str, subtitle: &str) -> (gtk4::Button, gtk4::Label) {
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
    (btn, sub)
}

fn set_active_class(widget: &impl IsA<gtk4::Widget>, active: bool) {
    if active {
        widget.as_ref().add_css_class("active");
    } else {
        widget.as_ref().remove_css_class("active");
    }
}
