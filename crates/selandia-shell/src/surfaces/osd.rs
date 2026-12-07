//! Surface 5: Click-Through Non-Focus-Stealing `Micro-OSD` (`namespace = "selandia-osd"`).
//!
//! Anchored bottom-center on `Layer::Overlay` with `KeyboardMode::None` AND an explicit empty
//! `0×0` `cairo::Region` input region (`gdk4::Surface::set_input_region`) on realize & map
//! so pointer clicks pass straight through and focus is NEVER stolen!

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::Rgb;
use selandia_ipc::{OsdPayload, PerfMode};

use crate::surfaces::init_layer_window;
use crate::wayland_bridge::{apply_empty_input_region, install_click_through_guard};

const OSD_TIMEOUT_MS: u64 = 1400;
const OSD_EPHEMERAL_TIMEOUT_MS: u64 = 180;

pub struct MicroOsdSurface {
    pub window: gtk4::ApplicationWindow,
    icon_image: gtk4::Image,
    swatch_dot: gtk4::DrawingArea,
    swatch_rgb: Rc<Cell<(f64, f64, f64)>>,
    title_label: gtk4::Label,
    level_bar: gtk4::LevelBar,
    value_label: gtk4::Label,
    timeout_ms: u64,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
    hide_timer: Rc<RefCell<Option<glib::SourceId>>>,
}

impl MicroOsdSurface {
    pub fn new(app: &gtk4::Application, ephemeral: bool) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("Selandia Micro-OSD"));
        init_layer_window(&window, "selandia-osd", Layer::Overlay, KeyboardMode::None);
        install_click_through_guard(&window);

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Bottom, true);
            window.set_margin(Edge::Bottom, 64);
        }

        let outer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        outer.set_can_target(false);

        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        pill.add_css_class("nyx-osd-pill");
        pill.set_size_request(248, 48);
        pill.set_valign(gtk4::Align::Center);
        pill.set_can_target(false);
        pill.set_margin_top(8);
        pill.set_margin_bottom(8);
        pill.set_margin_start(12);
        pill.set_margin_end(12);

        let icon_image = gtk4::Image::from_icon_name("audio-volume-high-symbolic");
        icon_image.set_pixel_size(18);

        let swatch_rgb = Rc::new(Cell::new((0.22, 0.77, 0.73)));
        let swatch_dot = gtk4::DrawingArea::new();
        swatch_dot.set_content_width(18);
        swatch_dot.set_content_height(18);
        swatch_dot.set_visible(false);
        {
            let rgb_ref = Rc::clone(&swatch_rgb);
            swatch_dot.set_draw_func(move |_, cr, w, h| {
                let (r, g, b) = rgb_ref.get();
                cr.set_source_rgb(r, g, b);
                cr.arc(
                    f64::from(w) * 0.5,
                    f64::from(h) * 0.5,
                    f64::from(w.min(h)) * 0.45,
                    0.0,
                    std::f64::consts::TAU,
                );
                let _ = cr.fill();
            });
        }

        let mid_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        mid_col.set_hexpand(true);
        mid_col.set_valign(gtk4::Align::Center);

        let title_label = gtk4::Label::new(Some("音量"));
        title_label.add_css_class("nyx-caption");
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        title_label.set_single_line_mode(true);

        let level_bar = gtk4::LevelBar::for_interval(0.0, 1.0);
        level_bar.add_css_class("nyx-osd-level");
        level_bar.set_value(0.65);

        mid_col.append(&title_label);
        mid_col.append(&level_bar);

        let value_label = gtk4::Label::new(Some("65%"));
        value_label.add_css_class("nyx-telemetry-value");
        value_label.set_halign(gtk4::Align::End);

        pill.append(&icon_image);
        pill.append(&swatch_dot);
        pill.append(&mid_col);
        pill.append(&value_label);
        outer.append(&pill);
        window.set_child(Some(&outer));

        Self {
            window,
            icon_image,
            swatch_dot,
            swatch_rgb,
            title_label,
            level_bar,
            value_label,
            timeout_ms: if ephemeral {
                OSD_EPHEMERAL_TIMEOUT_MS
            } else {
                OSD_TIMEOUT_MS
            },
            active: Rc::new(Cell::new(false)),
            unmap_seq: Rc::new(Cell::new(0)),
            hide_timer: Rc::new(RefCell::new(None)),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    pub fn hide_immediately(&self) {
        if let Some(src) = self.hide_timer.borrow_mut().take() {
            src.remove();
        }
        schedule_osd_unmap(
            self.window.clone(),
            Rc::clone(&self.active),
            Rc::clone(&self.unmap_seq),
        );
    }

    /// Show or update the click-through Micro-OSD pill without touching keyboard/pointer focus,
    /// resetting the `1400ms` auto-hide countdown.
    pub fn show_payload(&self, payload: &OsdPayload) {
        self.swatch_dot.set_visible(false);
        self.icon_image.set_visible(true);

        match payload {
            OsdPayload::Volume {
                percent,
                muted,
                device_label,
            } => {
                let icon = if *muted || *percent == 0 {
                    "audio-volume-muted-symbolic"
                } else if *percent < 35 {
                    "audio-volume-low-symbolic"
                } else if *percent < 75 {
                    "audio-volume-medium-symbolic"
                } else {
                    "audio-volume-high-symbolic"
                };
                self.icon_image.set_icon_name(Some(icon));
                self.title_label
                    .set_text(device_label.as_deref().unwrap_or("音频输出"));
                self.level_bar.set_visible(true);
                let max_v = if *percent > 100 { 150.0 } else { 100.0 };
                self.level_bar
                    .set_value(if *muted { 0.0 } else { (f64::from(*percent) / max_v).clamp(0.0, 1.0) });
                self.value_label.set_text(&if *muted {
                    "静音".to_string()
                } else {
                    format!("{percent}%")
                });
            }
            OsdPayload::MicMute { muted } => {
                self.icon_image.set_icon_name(Some(if *muted {
                    "microphone-sensitivity-muted-symbolic"
                } else {
                    "microphone-sensitivity-high-symbolic"
                }));
                self.title_label.set_text("麦克风输入");
                self.level_bar.set_visible(false);
                self.value_label
                    .set_text(if *muted { "已静音" } else { "已开启" });
            }
            OsdPayload::Brightness {
                percent,
                output_name,
            } => {
                self.icon_image
                    .set_icon_name(Some("display-brightness-symbolic"));
                self.title_label
                    .set_text(output_name.as_deref().unwrap_or("屏幕亮度"));
                self.level_bar.set_visible(true);
                self.level_bar
                    .set_value((f64::from(*percent) / 100.0).clamp(0.0, 1.0));
                self.value_label.set_text(&format!("{percent}%"));
            }
            OsdPayload::PerformanceMode { mode, auto_enabled } => {
                self.icon_image
                    .set_icon_name(Some("power-profile-performance-symbolic"));
                let name_zh = match mode {
                    PerfMode::Eco => "节能 Eco",
                    PerfMode::Balanced => "平衡 Balanced",
                    PerfMode::Performance => "性能 Perf",
                    PerfMode::Gaming => "电竞 Gaming",
                };
                self.title_label.set_text(if *auto_enabled {
                    "性能调度 (AUTO)"
                } else {
                    "性能调度"
                });
                self.level_bar.set_visible(false);
                self.value_label.set_text(name_zh);
            }
            OsdPayload::IdleInhibit { active } => {
                self.icon_image
                    .set_icon_name(Some("weather-clear-symbolic"));
                self.title_label.set_text("常亮抑制 Stay-Awake");
                self.level_bar.set_visible(false);
                self.value_label
                    .set_text(if *active { "已启用" } else { "已关闭" });
            }
            OsdPayload::DoNotDisturb { enabled } => {
                self.icon_image.set_icon_name(Some(if *enabled {
                    "notifications-disabled-symbolic"
                } else {
                    "preferences-system-notifications-symbolic"
                }));
                self.title_label.set_text("勿扰模式 Focus");
                self.level_bar.set_visible(false);
                self.value_label
                    .set_text(if *enabled { "已静默" } else { "已恢复" });
            }
            OsdPayload::WallpaperChanged { path } => {
                self.icon_image
                    .set_icon_name(Some("preferences-desktop-wallpaper-symbolic"));
                let fname = Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(path.as_str());
                self.title_label.set_text(fname);
                self.level_bar.set_visible(false);
                self.value_label.set_text("壁纸切换");
            }
            OsdPayload::MediaPlayback {
                title,
                artist,
                playing,
            } => {
                self.icon_image.set_icon_name(Some(if *playing {
                    "media-playback-start-symbolic"
                } else {
                    "media-playback-pause-symbolic"
                }));
                self.title_label.set_text(if artist.is_empty() {
                    title
                } else {
                    artist
                });
                self.level_bar.set_visible(false);
                self.value_label
                    .set_text(if *playing { "播放" } else { "暂停" });
            }
            OsdPayload::Custom {
                icon,
                label,
                progress,
            } => {
                if let Some(hex) = icon.strip_prefix("color-swatch:")
                    && let Ok(rgb) = Rgb::from_hex(hex)
                {
                    self.swatch_rgb.set((
                        f64::from(rgb.r) / 255.0,
                        f64::from(rgb.g) / 255.0,
                        f64::from(rgb.b) / 255.0,
                    ));
                    self.icon_image.set_visible(false);
                    self.swatch_dot.set_visible(true);
                    self.swatch_dot.queue_draw();
                } else {
                    self.icon_image.set_icon_name(Some(if icon.is_empty() {
                        "dialog-information-symbolic"
                    } else {
                        icon
                    }));
                }
                self.title_label.set_text(label);
                if let Some(p) = progress {
                    self.level_bar.set_visible(true);
                    self.level_bar.set_value(f64::from(p.clamp(0.0, 1.0)));
                    self.value_label
                        .set_text(&format!("{:.0}%", p.clamp(0.0, 1.0) * 100.0));
                } else {
                    self.level_bar.set_visible(false);
                    self.value_label.set_text("");
                }
            }
        }

        self.active.set(true);
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        self.window.set_opacity(1.0);
        if !self.window.is_visible() {
            self.window.set_visible(true);
        }
        // Re-assert empty `0×0` Cairo input region on every show so clicks always pass through!
        apply_empty_input_region(&self.window);

        if let Some(prev) = self.hide_timer.borrow_mut().take() {
            prev.remove();
        }
        let win_ref = self.window.clone();
        let active_ref = Rc::clone(&self.active);
        let seq_ref = Rc::clone(&self.unmap_seq);
        let slot_ref = Rc::clone(&self.hide_timer);
        let timeout_ms = self.timeout_ms;
        let src = glib::timeout_add_local(Duration::from_millis(timeout_ms), move || {
            schedule_osd_unmap(
                win_ref.clone(),
                Rc::clone(&active_ref),
                Rc::clone(&seq_ref),
            );
            *slot_ref.borrow_mut() = None;
            glib::ControlFlow::Break
        });
        *self.hide_timer.borrow_mut() = Some(src);
    }
}

fn schedule_osd_unmap(
    win: gtk4::ApplicationWindow,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
) {
    active.set(false);
    let seq = unmap_seq.get().wrapping_add(1);
    unmap_seq.set(seq);
    win.set_opacity(0.0);
    glib::timeout_add_local_once(Duration::from_millis(48), move || {
        if !active.get() && unmap_seq.get() == seq {
            win.set_visible(false);
            win.set_opacity(1.0);
        }
    });
}
