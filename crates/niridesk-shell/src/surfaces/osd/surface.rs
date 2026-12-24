//! GTK4 `MicroOsdSurface` widget construction, payload presentation, and burst coalescing.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::{Rgb, tr};
use niridesk_ipc::{OsdPayload, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::reclaim::{
    OSD_EPHEMERAL_RECLAIM_DELAY_MS, OSD_EPHEMERAL_TIMEOUT_MS, OSD_RECLAIM_DELAY_MS,
    OSD_TIMEOUT_MS, compute_osd_bottom_margin, schedule_osd_unmap,
};
use super::stage_projection::{
    VolumeOsdTone, classify_volume_osd_tone, format_desktop_mode_osd, loc_or_def,
    swatch_ring_uses_light_border,
};
use crate::state::UiEvent;
use crate::surfaces::{
    init_layer_window, notification_bell_icon_name, perf_mode_icon_name,
    resolve_monitor_height_px, wallpaper_icon_name,
};
use crate::wayland_bridge::{apply_empty_input_region, install_click_through_guard};

pub struct MicroOsdSurface {
    pub window: gtk4::ApplicationWindow,
    pub(super) pill: gtk4::Box,
    icon_image: gtk4::Image,
    pub(super) swatch_dot: gtk4::DrawingArea,
    swatch_rgb: Rc<Cell<(f64, f64, f64)>>,
    pub(super) title_label: gtk4::Label,
    pub(super) level_bar: gtk4::LevelBar,
    pub(super) value_label: gtk4::Label,
    locale: Cell<UiLocale>,
    ephemeral: bool,
    reduced_motion: Rc<Cell<bool>>,
    timeout_ms: u64,
    active: Rc<Cell<bool>>,
    pub(super) unmap_seq: Rc<Cell<u64>>,
    pub(super) hide_timer: Rc<RefCell<Option<glib::SourceId>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl MicroOsdSurface {
    pub fn new(
        app: &gtk4::Application,
        ephemeral: bool,
        locale: UiLocale,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc_or_def(locale),
            "NiriDesk OSD 提示",
            "NiriDesk Micro-OSD",
        )));
        init_layer_window(&window, "niridesk-osd", Layer::Overlay, KeyboardMode::None);
        install_click_through_guard(&window);

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Bottom, true);
            window.set_margin(
                Edge::Bottom,
                compute_osd_bottom_margin(resolve_monitor_height_px()),
            );
        }

        let outer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        outer.set_can_target(false);

        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        pill.add_css_class("nd-osd-pill");
        pill.set_size_request(248, 48);
        pill.set_valign(gtk4::Align::Center);
        pill.set_can_target(false);
        pill.set_margin_top(0);
        pill.set_margin_bottom(0);
        pill.set_margin_start(0);
        pill.set_margin_end(0);

        let icon_image = gtk4::Image::from_icon_name("audio-volume-high-symbolic");
        icon_image.set_pixel_size(16);

        let swatch_rgb = Rc::new(Cell::new((0.22, 0.77, 0.73)));
        let swatch_dot = gtk4::DrawingArea::new();
        swatch_dot.set_content_width(20);
        swatch_dot.set_content_height(20);
        swatch_dot.set_visible(false);
        {
            let rgb_ref = Rc::clone(&swatch_rgb);
            swatch_dot.set_draw_func(move |_, cr, w, h| {
                let (r, g, b) = rgb_ref.get();
                let radius = (f64::from(w.min(h)) * 0.45).max(1.0);
                cr.set_source_rgb(r, g, b);
                cr.arc(
                    f64::from(w) * 0.5,
                    f64::from(h) * 0.5,
                    radius,
                    0.0,
                    std::f64::consts::TAU,
                );
                let _ = cr.fill_preserve();
                cr.set_line_width(1.0);
                if swatch_ring_uses_light_border(r, g, b) {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
                } else {
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
                }
                let _ = cr.stroke();
            });
        }

        let mid_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        mid_col.set_hexpand(true);
        mid_col.set_valign(gtk4::Align::Center);

        let title_label = gtk4::Label::new(Some(tr(locale, "音频输出", "Audio Output")));
        title_label.add_css_class("nd-caption");
        title_label.set_halign(gtk4::Align::Start);
        title_label.set_ellipsize(pango::EllipsizeMode::End);
        title_label.set_single_line_mode(true);
        title_label.set_max_width_chars(28);

        let level_bar = gtk4::LevelBar::for_interval(0.0, 1.0);
        level_bar.add_css_class("nd-osd-level");
        level_bar.set_value(0.65);

        mid_col.append(&title_label);
        mid_col.append(&level_bar);

        let value_label = gtk4::Label::new(Some("65%"));
        value_label.add_css_class("nd-telemetry-value");
        value_label.add_css_class("nd-tabular");
        value_label.set_width_chars(5);
        value_label.set_xalign(1.0);
        value_label.set_halign(gtk4::Align::End);

        pill.append(&icon_image);
        pill.append(&swatch_dot);
        pill.append(&mid_col);
        pill.append(&value_label);
        outer.append(&pill);
        window.set_child(Some(&outer));

        Self {
            window,
            pill,
            icon_image,
            swatch_dot,
            swatch_rgb,
            title_label,
            level_bar,
            value_label,
            locale: Cell::new(locale),
            ephemeral,
            reduced_motion: Rc::new(Cell::new(false)),
            timeout_ms: if ephemeral {
                OSD_EPHEMERAL_TIMEOUT_MS
            } else {
                OSD_TIMEOUT_MS
            },
            active: Rc::new(Cell::new(false)),
            unmap_seq: Rc::new(Cell::new(0)),
            hide_timer: Rc::new(RefCell::new(None)),
            ui_tx,
        }
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.set(reduced);
    }

    /// Re-synchronize `Micro-OSD` bottom offset to the active monitor's logical height.
    pub fn sync_monitor_placement(&self) {
        if gtk4_layer_shell::is_supported() {
            self.window.set_margin(
                Edge::Bottom,
                compute_osd_bottom_margin(resolve_monitor_height_px()),
            );
        }
    }

    fn unmap_fade_ms(&self) -> u64 {
        if self.ephemeral || self.reduced_motion.get() {
            0
        } else {
            120
        }
    }

    const fn reclaim_delay_ms(&self) -> u64 {
        if self.ephemeral {
            OSD_EPHEMERAL_RECLAIM_DELAY_MS
        } else {
            OSD_RECLAIM_DELAY_MS
        }
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "NiriDesk OSD 提示", "NiriDesk Micro-OSD")));
        if !self.is_active() {
            self.title_label
                .set_text(tr(loc, "音频输出", "Audio Output"));
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Populate or reset sample widgets during startup prewarm without arming hide timers or IPC.
    pub(crate) fn set_prewarm_sample(&self, active: bool) {
        if self.active.get() {
            return;
        }
        if active {
            self.swatch_dot.set_visible(false);
            self.icon_image.set_visible(true);
            self.icon_image
                .set_icon_name(Some("audio-volume-high-symbolic"));
            self.title_label.set_text("PipeWire");
            self.level_bar.set_visible(true);
            self.level_bar.set_value(0.75);
            self.value_label.set_width_chars(5);
            self.value_label.set_text("75%");
            self.window.set_size_request(280, 44);
        } else {
            self.window.set_size_request(-1, -1);
        }
    }

    pub fn hide_immediately(&self) {
        if let Some(src) = self.hide_timer.borrow_mut().take() {
            src.remove();
        }
        schedule_osd_unmap(
            self.window.clone(),
            Rc::clone(&self.active),
            Rc::clone(&self.unmap_seq),
            self.ui_tx.clone(),
            self.unmap_fade_ms(),
            self.reclaim_delay_ms(),
        );
    }

    /// Display a crisp, non-focus-stealing confirmation pill after a Desktop Mode apply or Undo.
    pub fn show_desktop_mode(&self, mode_key: &str, locale: UiLocale) {
        let (icon_name, title, status_label) = format_desktop_mode_osd(mode_key, locale);
        self.swatch_dot.set_visible(false);
        self.icon_image.set_visible(true);
        self.title_label.remove_css_class("nd-user-content");
        self.apply_volume_tone(VolumeOsdTone::Normal);

        self.icon_image.set_icon_name(Some(icon_name));
        self.title_label.set_text(title);
        self.level_bar.set_visible(false);
        self.value_label.set_width_chars(-1);
        self.value_label.set_text(status_label);
        self.present_and_arm_hide();
    }

    /// Show or update the click-through Micro-OSD pill without touching keyboard/pointer focus.
    pub fn show_payload(&self, payload: &OsdPayload) {
        let loc = self.locale.get();
        self.swatch_dot.set_visible(false);
        self.icon_image.set_visible(true);
        self.title_label.remove_css_class("nd-user-content");
        self.apply_volume_tone(VolumeOsdTone::Normal);

        match payload {
            OsdPayload::Volume {
                percent,
                muted,
                device_label,
            } => {
                let tone = classify_volume_osd_tone(*percent, *muted);
                self.apply_volume_tone(tone);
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
                self.title_label.set_text(
                    device_label
                        .as_deref()
                        .unwrap_or(tr(loc, "音频输出", "Audio Output")),
                );
                self.level_bar.set_visible(true);
                let max_v = if *percent > 100 { 150.0 } else { 100.0 };
                self.level_bar.set_value(if *muted {
                    0.0
                } else {
                    (f64::from(*percent) / max_v).clamp(0.0, 1.0)
                });
                self.value_label.set_width_chars(if *muted { -1 } else { 5 });
                self.value_label.set_text(&if *muted {
                    tr(loc, "静音", "Muted").to_string()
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
                self.title_label
                    .set_text(tr(loc, "麦克风输入", "Microphone"));
                self.level_bar.set_visible(false);
                self.value_label.set_width_chars(-1);
                self.value_label.set_text(if *muted {
                    tr(loc, "已静音", "Muted")
                } else {
                    tr(loc, "已开启", "Live")
                });
            }
            OsdPayload::Brightness {
                percent,
                output_name,
            } => {
                self.icon_image
                    .set_icon_name(Some("display-brightness-symbolic"));
                self.title_label.set_text(
                    output_name
                        .as_deref()
                        .unwrap_or(tr(loc, "屏幕亮度", "Brightness")),
                );
                self.level_bar.set_visible(true);
                self.level_bar
                    .set_value((f64::from(*percent) / 100.0).clamp(0.0, 1.0));
                self.value_label.set_width_chars(5);
                self.value_label.set_text(&format!("{percent}%"));
            }
            OsdPayload::PerformanceMode { mode, auto_enabled } => {
                self.icon_image
                    .set_icon_name(Some(perf_mode_icon_name(*mode)));
                self.title_label.set_text(if *auto_enabled {
                    tr(loc, "性能调度（自动）", "Performance (Auto)")
                } else {
                    tr(loc, "性能调度", "Performance")
                });
                self.level_bar.set_visible(false);
                self.value_label.set_width_chars(-1);
                self.value_label.set_text(mode.label(loc));
            }
            OsdPayload::IdleInhibit { active } => {
                self.icon_image
                    .set_icon_name(Some("weather-clear-symbolic"));
                self.title_label
                    .set_text(tr(loc, "常亮防休眠", "Stay Awake"));
                self.level_bar.set_visible(false);
                self.value_label.set_width_chars(-1);
                self.value_label.set_text(if *active {
                    tr(loc, "已启用", "Enabled")
                } else {
                    tr(loc, "已关闭", "Disabled")
                });
            }
            OsdPayload::DoNotDisturb { enabled } => {
                self.icon_image
                    .set_icon_name(Some(notification_bell_icon_name(*enabled)));
                self.title_label
                    .set_text(tr(loc, "勿扰模式", "Do Not Disturb"));
                self.level_bar.set_visible(false);
                self.value_label.set_width_chars(-1);
                self.value_label.set_text(if *enabled {
                    tr(loc, "已开启", "Enabled")
                } else {
                    tr(loc, "已关闭", "Disabled")
                });
            }
            OsdPayload::WallpaperChanged { path } => {
                self.icon_image.set_icon_name(Some(wallpaper_icon_name()));
                let disp_opt = Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty());
                if let Some(fname) = disp_opt {
                    // Mark dynamic wallpaper filename as user content so `zh_CN` static copy
                    // checks stay strict while still never leaking the full home directory path.
                    self.title_label.add_css_class("nd-user-content");
                    self.title_label.set_text(fname);
                } else {
                    self.title_label
                        .set_text(tr(loc, "桌面壁纸", "Wallpaper"));
                }
                self.level_bar.set_visible(false);
                self.value_label.set_width_chars(-1);
                self.value_label
                    .set_text(tr(loc, "壁纸已切换", "Wallpaper"));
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
                let display_title = match (title.trim(), artist.trim()) {
                    ("", a) => a.to_string(),
                    (t, "") => t.to_string(),
                    (t, a) => format!("{t} · {a}"),
                };
                self.title_label.set_text(&display_title);
                self.level_bar.set_visible(false);
                self.value_label.set_width_chars(-1);
                self.value_label.set_text(if *playing {
                    tr(loc, "播放", "Playing")
                } else {
                    tr(loc, "暂停", "Paused")
                });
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
                    self.value_label.set_width_chars(5);
                    self.value_label
                        .set_text(&format!("{:.0}%", p.clamp(0.0, 1.0) * 100.0));
                } else {
                    self.level_bar.set_visible(false);
                    self.value_label.set_width_chars(-1);
                    self.value_label.set_text("");
                }
            }
        }

        self.present_and_arm_hide();
    }

    fn present_and_arm_hide(&self) {
        self.active.set(true);
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        self.window.set_opacity(1.0);
        let was_visible = self.window.is_visible();
        if !was_visible {
            self.window.set_visible(true);
            apply_empty_input_region(&self.window);
            let _ = self.ui_tx.send(UiEvent::SyncCompositorBlur);
        }

        if let Some(prev) = self.hide_timer.borrow_mut().take() {
            prev.remove();
        }
        let win_ref = self.window.clone();
        let active_ref = Rc::clone(&self.active);
        let seq_ref = Rc::clone(&self.unmap_seq);
        let slot_ref = Rc::clone(&self.hide_timer);
        let tx_ref = self.ui_tx.clone();
        let timeout_ms = self.timeout_ms;
        let fade_ms = self.unmap_fade_ms();
        let reclaim_ms = self.reclaim_delay_ms();
        let src = glib::timeout_add_local(Duration::from_millis(timeout_ms), move || {
            schedule_osd_unmap(
                win_ref.clone(),
                Rc::clone(&active_ref),
                Rc::clone(&seq_ref),
                tx_ref.clone(),
                fade_ms,
                reclaim_ms,
            );
            *slot_ref.borrow_mut() = None;
            glib::ControlFlow::Break
        });
        *self.hide_timer.borrow_mut() = Some(src);
    }

    fn apply_volume_tone(&self, tone: VolumeOsdTone) {
        for w in [
            self.pill.upcast_ref::<gtk4::Widget>(),
            self.level_bar.upcast_ref::<gtk4::Widget>(),
            self.value_label.upcast_ref::<gtk4::Widget>(),
        ] {
            w.remove_css_class("overamp");
            w.remove_css_class("warn");
            w.remove_css_class("nd-badge-warn");
            w.remove_css_class("muted");
            w.remove_css_class("dim");
        }
        match tone {
            VolumeOsdTone::Normal => {}
            VolumeOsdTone::Overamp => {
                self.pill.add_css_class("overamp");
                self.level_bar.add_css_class("overamp");
                self.value_label.add_css_class("warn");
                self.value_label.add_css_class("nd-badge-warn");
            }
            VolumeOsdTone::Muted => {
                self.pill.add_css_class("muted");
                self.level_bar.add_css_class("muted");
                self.value_label.add_css_class("dim");
            }
        }
    }
}

impl Drop for MicroOsdSurface {
    fn drop(&mut self) {
        if let Some(src) = self.hide_timer.borrow_mut().take() {
            src.remove();
        }
    }
}
