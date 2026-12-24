//! Surface 5: Click-Through Non-Focus-Stealing `Micro-OSD` (`namespace = "niridesk-osd"`).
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
use niridesk_design::{Rgb, tr};
use niridesk_ipc::stage::{StageOsdState, StageOsdTone};
use niridesk_ipc::{OsdPayload, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;
use crate::surfaces::{
    init_layer_window, notification_bell_icon_name, perf_mode_icon_name,
    resolve_first_available_icon, resolve_monitor_height_px, wallpaper_icon_name,
};
use crate::wayland_bridge::{apply_empty_input_region, install_click_through_guard};

/// Compute bottom-center offset for `Micro-OSD` proportionally to active monitor height so the
/// pill breathes cleanly above the bottom edge from `720p` through `4K`.
pub(crate) fn compute_osd_bottom_margin(monitor_height_px: i32) -> i32 {
    ((f64::from(monitor_height_px.max(600))) * 0.06)
        .round()
        .clamp(44.0, 72.0) as i32
}

const OSD_TIMEOUT_MS: u64 = 1400;
const OSD_EPHEMERAL_TIMEOUT_MS: u64 = 180;
const OSD_RECLAIM_DELAY_MS: u64 = 350;
const OSD_EPHEMERAL_RECLAIM_DELAY_MS: u64 = 150;

pub struct MicroOsdSurface {
    pub window: gtk4::ApplicationWindow,
    pill: gtk4::Box,
    icon_image: gtk4::Image,
    swatch_dot: gtk4::DrawingArea,
    swatch_rgb: Rc<Cell<(f64, f64, f64)>>,
    title_label: gtk4::Label,
    level_bar: gtk4::LevelBar,
    value_label: gtk4::Label,
    locale: Cell<UiLocale>,
    ephemeral: bool,
    reduced_motion: Rc<Cell<bool>>,
    timeout_ms: u64,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
    hide_timer: Rc<RefCell<Option<glib::SourceId>>>,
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
        window.set_title(Some(tr(loc_or_def(locale), "NiriDesk OSD 提示", "NiriDesk Micro-OSD")));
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

/// Resolve `(symbolic_icon_name, title, status_label)` for Desktop Mode switch OSD feedback.
/// Guaranteed strictly single-language for both `UiLocale::ZhCn` and `UiLocale::EnUs`.
pub(crate) fn format_desktop_mode_osd(
    mode_key: &str,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    let norm = mode_key.trim().to_ascii_lowercase();
    let title = tr(locale, "桌面模式", "Desktop Mode");
    match norm.as_str() {
        "focus" | "work" | "study" => (
            resolve_first_available_icon(&[
                "weather-clear-night-symbolic",
                "notifications-disabled-symbolic",
            ]),
            title,
            tr(locale, "专注模式", "Focus"),
        ),
        "gaming" | "game" => (
            resolve_first_available_icon(&["input-gaming-symbolic", "applications-games-symbolic"]),
            title,
            tr(locale, "游戏模式", "Gaming"),
        ),
        "presentation" | "present" | "meeting" => (
            resolve_first_available_icon(&[
                "video-display-symbolic",
                "preferences-desktop-display-symbolic",
            ]),
            title,
            tr(locale, "演示模式", "Presentation"),
        ),
        "eco" | "saver" | "battery" => (
            resolve_first_available_icon(&[
                "power-profile-power-saver-symbolic",
                "battery-good-symbolic",
            ]),
            title,
            tr(locale, "节能模式", "Eco"),
        ),
        "undo" | "restore" => (
            resolve_first_available_icon(&["edit-undo-symbolic", "view-refresh-symbolic"]),
            title,
            tr(locale, "已恢复先前模式", "Restored"),
        ),
        _ => (
            resolve_first_available_icon(&[
                "preferences-desktop-display-symbolic",
                "dialog-information-symbolic",
            ]),
            title,
            tr(locale, "已切换", "Updated"),
        ),
    }
}

/// Project a Desktop Mode switch into a sanitized [`StageOsdState`] sharing identical copy
/// with GTK4's `MicroOsdSurface`.
pub(crate) fn project_desktop_mode_to_stage_osd(
    mode_key: &str,
    locale: UiLocale,
    monitor_height_px: i32,
    timeout_ms: u32,
) -> StageOsdState {
    let (icon_name, title, status_label) = format_desktop_mode_osd(mode_key, locale);
    StageOsdState {
        title: title.to_string(),
        value_label: Some(status_label.to_string()),
        progress: None,
        icon_slot: Some(icon_name.chars().take(24).collect()),
        swatch_rgb: None,
        tone: StageOsdTone::Normal,
        bottom_margin_px: compute_osd_bottom_margin(monitor_height_px),
        timeout_ms,
    }
    .sanitized()
}

/// Project an [`OsdPayload`] into a sanitized [`StageOsdState`] sharing identical single-language
/// copy and semantic tone rules with GTK4's `MicroOsdSurface`.
pub(crate) fn project_osd_payload_to_stage(
    payload: &OsdPayload,
    locale: UiLocale,
    monitor_height_px: i32,
    timeout_ms: u32,
) -> StageOsdState {
    let margin = compute_osd_bottom_margin(monitor_height_px);
    let mut state = StageOsdState {
        bottom_margin_px: margin,
        timeout_ms,
        ..StageOsdState::default()
    };
    match payload {
        OsdPayload::Volume {
            percent,
            muted,
            device_label,
        } => {
            state.tone = match classify_volume_osd_tone(*percent, *muted) {
                VolumeOsdTone::Normal => StageOsdTone::Normal,
                VolumeOsdTone::Overamp => StageOsdTone::Warn,
                VolumeOsdTone::Muted => StageOsdTone::Muted,
            };
            state.icon_slot = Some("vol".to_string());
            state.title = device_label
                .as_deref()
                .unwrap_or(tr(locale, "音频输出", "Audio Output"))
                .to_string();
            let max_v = if *percent > 100 { 150.0 } else { 100.0 };
            state.progress = Some(if *muted {
                0.0
            } else {
                (f32::from(*percent) / max_v).clamp(0.0, 1.0)
            });
            state.value_label = Some(if *muted {
                tr(locale, "静音", "Muted").to_string()
            } else {
                format!("{percent}%")
            });
        }
        OsdPayload::MicMute { muted } => {
            state.tone = if *muted {
                StageOsdTone::Muted
            } else {
                StageOsdTone::Normal
            };
            state.icon_slot = Some("mic_muted".to_string());
            state.title = tr(locale, "麦克风输入", "Microphone").to_string();
            state.value_label = Some(if *muted {
                tr(locale, "已静音", "Muted").to_string()
            } else {
                tr(locale, "已开启", "Live").to_string()
            });
        }
        OsdPayload::Brightness {
            percent,
            output_name,
        } => {
            state.icon_slot = Some("brightness".to_string());
            state.title = output_name
                .as_deref()
                .unwrap_or(tr(locale, "屏幕亮度", "Brightness"))
                .to_string();
            state.progress = Some((f32::from(*percent) / 100.0).clamp(0.0, 1.0));
            state.value_label = Some(format!("{percent}%"));
        }
        OsdPayload::PerformanceMode { mode, auto_enabled } => {
            state.icon_slot = Some("perf".to_string());
            state.title = if *auto_enabled {
                tr(locale, "性能调度（自动）", "Performance (Auto)")
            } else {
                tr(locale, "性能调度", "Performance")
            }
            .to_string();
            state.value_label = Some(mode.label(locale).to_string());
        }
        OsdPayload::IdleInhibit { active } => {
            state.icon_slot = Some("awake".to_string());
            state.title = tr(locale, "常亮防休眠", "Stay Awake").to_string();
            state.value_label = Some(if *active {
                tr(locale, "已启用", "Enabled").to_string()
            } else {
                tr(locale, "已关闭", "Disabled").to_string()
            });
        }
        OsdPayload::DoNotDisturb { enabled } => {
            state.icon_slot = Some("notif".to_string());
            state.title = tr(locale, "勿扰模式", "Do Not Disturb").to_string();
            state.value_label = Some(if *enabled {
                tr(locale, "已开启", "Enabled").to_string()
            } else {
                tr(locale, "已关闭", "Disabled").to_string()
            });
        }
        OsdPayload::WallpaperChanged { path } => {
            state.icon_slot = Some("wallpaper".to_string());
            state.title = Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(tr(locale, "桌面壁纸", "Wallpaper"))
                .to_string();
            state.value_label = Some(tr(locale, "壁纸已切换", "Wallpaper").to_string());
        }
        OsdPayload::MediaPlayback {
            title,
            artist,
            playing,
        } => {
            state.icon_slot = Some("media".to_string());
            state.title = match (title.trim(), artist.trim()) {
                ("", a) => a.to_string(),
                (t, "") => t.to_string(),
                (t, a) => format!("{t} · {a}"),
            };
            state.value_label = Some(if *playing {
                tr(locale, "播放", "Playing").to_string()
            } else {
                tr(locale, "暂停", "Paused").to_string()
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
                state.swatch_rgb = Some([rgb.r, rgb.g, rgb.b]);
            }
            state.title = label.clone();
            if let Some(p) = progress {
                let c = p.clamp(0.0, 1.0);
                state.progress = Some(c);
                state.value_label = Some(format!("{:.0}%", c * 100.0));
            }
        }
    }
    state.sanitized()
}

pub(crate) fn swatch_ring_uses_light_border(r: f64, g: f64, b: f64) -> bool {
    let to_u8 = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let c = Rgb::new(to_u8(r), to_u8(g), to_u8(b));
    c.contrast_ratio(Rgb::WHITE) >= c.contrast_ratio(Rgb::BLACK)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolumeOsdTone {
    Normal,
    Overamp,
    Muted,
}

pub(crate) const fn classify_volume_osd_tone(percent: u16, muted: bool) -> VolumeOsdTone {
    if muted {
        VolumeOsdTone::Muted
    } else if percent > 100 {
        VolumeOsdTone::Overamp
    } else {
        VolumeOsdTone::Normal
    }
}

const fn loc_or_def(loc: UiLocale) -> UiLocale {
    loc
}

fn schedule_osd_reclaim(
    win: gtk4::ApplicationWindow,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
    seq: u64,
    reclaim_delay_ms: u64,
) {
    glib::source::timeout_add_local_full(
        Duration::from_millis(reclaim_delay_ms),
        glib::Priority::LOW,
        move || {
            if !active.get()
                && unmap_seq.get() == seq
                && !win.is_visible()
                && !win.is_mapped()
                && win.is_realized()
            {
                let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win);
                WidgetExt::unrealize(&win);
                if was_gl {
                    crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                }
                crate::daemon::schedule_coalesced_allocator_trim();
            }
            glib::ControlFlow::Break
        },
    );
}

fn schedule_osd_unmap(
    win: gtk4::ApplicationWindow,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
    ui_tx: UnboundedSender<UiEvent>,
    fade_ms: u64,
    reclaim_delay_ms: u64,
) {
    active.set(false);
    let seq = unmap_seq.get().wrapping_add(1);
    unmap_seq.set(seq);
    if fade_ms == 0 {
        let win_done = win.clone();
        let active_done = Rc::clone(&active);
        let seq_done = Rc::clone(&unmap_seq);
        crate::surfaces::unmap_window_when_frame_idle(
            win,
            move || !active.get() && unmap_seq.get() == seq,
            move || {
                win_done.set_opacity(1.0);
                let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                schedule_osd_reclaim(win_done, active_done, seq_done, seq, reclaim_delay_ms);
            },
        );
        return;
    }
    win.set_opacity(0.0);
    glib::timeout_add_local_once(Duration::from_millis(fade_ms), move || {
        if !active.get() && unmap_seq.get() == seq {
            let win_done = win.clone();
            let active_done = Rc::clone(&active);
            let seq_done = Rc::clone(&unmap_seq);
            crate::surfaces::unmap_window_when_frame_idle(
                win,
                move || !active.get() && unmap_seq.get() == seq,
                move || {
                    win_done.set_opacity(1.0);
                    let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                    schedule_osd_reclaim(win_done, active_done, seq_done, seq, reclaim_delay_ms);
                },
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;

    #[test]
    fn volume_osd_tone_distinguishes_normal_overamp_and_muted() {
        assert_eq!(classify_volume_osd_tone(0, false), VolumeOsdTone::Normal);
        assert_eq!(classify_volume_osd_tone(100, false), VolumeOsdTone::Normal);
        assert_eq!(classify_volume_osd_tone(101, false), VolumeOsdTone::Overamp);
        assert_eq!(classify_volume_osd_tone(150, false), VolumeOsdTone::Overamp);
        assert_eq!(classify_volume_osd_tone(135, true), VolumeOsdTone::Muted);
        assert_eq!(classify_volume_osd_tone(0, true), VolumeOsdTone::Muted);
        assert!(swatch_ring_uses_light_border(0.05, 0.08, 0.14));
        assert!(!swatch_ring_uses_light_border(0.95, 0.96, 0.98));
    }

    #[test]
    fn osd_burst_coalescing_replaces_timer_and_hide_immediately_clears_active() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OsdUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

            osd.show_payload(&OsdPayload::Volume {
                percent: 120,
                muted: false,
                device_label: Some("PipeWire".to_string()),
            });
            assert!(osd.is_active());
            let seq1 = osd.unmap_seq.get();

            osd.show_payload(&OsdPayload::Brightness {
                percent: 65,
                output_name: Some("DP-6".to_string()),
            });
            assert!(osd.is_active());
            assert_eq!(osd.unmap_seq.get(), seq1.wrapping_add(1));

            osd.hide_immediately();
            assert!(!osd.is_active());
            assert!(osd.hide_timer.borrow().is_none());
            osd.window.set_visible(false);
        });
    }

    #[test]
    fn desktop_mode_osd_copy_is_strictly_single_language_and_non_focus_stealing() {
        use niridesk_design::validate_single_language_copy;

        crate::run_on_gtk_test_thread(|| {
            let cases = [
                ("focus", "专注模式", "Focus"),
                ("gaming", "游戏模式", "Gaming"),
                ("presentation", "演示模式", "Presentation"),
                ("eco", "节能模式", "Eco"),
                ("undo", "已恢复先前模式", "Restored"),
                ("restore", "已恢复先前模式", "Restored"),
                ("unknown", "已切换", "Updated"),
            ];
            for (key, zh_val, en_val) in cases {
                let (icon_zh, title_zh, val_zh) = format_desktop_mode_osd(key, UiLocale::ZhCn);
                let (icon_en, title_en, val_en) = format_desktop_mode_osd(key, UiLocale::EnUs);
                assert!(!icon_zh.is_empty());
                assert_eq!(icon_zh, icon_en);
                assert_eq!(val_zh, zh_val);
                assert_eq!(val_en, en_val);
                assert_eq!(validate_single_language_copy(UiLocale::ZhCn, title_zh), Ok(()));
                assert_eq!(validate_single_language_copy(UiLocale::ZhCn, val_zh), Ok(()));
                assert_eq!(validate_single_language_copy(UiLocale::EnUs, title_en), Ok(()));
                assert_eq!(validate_single_language_copy(UiLocale::EnUs, val_en), Ok(()));
            }

            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OsdDesktopModeUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

            osd.show_desktop_mode("focus", UiLocale::ZhCn);
            assert!(osd.is_active());
            assert!(!osd.level_bar.property::<bool>("visible"));
            assert_eq!(osd.title_label.text().as_str(), "桌面模式");
            assert_eq!(osd.value_label.text().as_str(), "专注模式");
            assert!(!osd.pill.can_target());

            osd.show_desktop_mode("undo", UiLocale::EnUs);
            assert!(osd.is_active());
            assert_eq!(osd.title_label.text().as_str(), "Desktop Mode");
            assert_eq!(osd.value_label.text().as_str(), "Restored");
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, osd.value_label.text().as_str()),
                Ok(())
            );

            osd.hide_immediately();
            osd.window.set_visible(false);
        });
    }

    #[test]
    fn desktop_mode_osd_handles_aliases_case_insensitivity_and_fallback() {
        crate::run_on_gtk_test_thread(|| {
            assert_eq!(format_desktop_mode_osd("  FOCUS ", UiLocale::EnUs).2, "Focus");
            assert_eq!(format_desktop_mode_osd("work", UiLocale::ZhCn).2, "专注模式");
            assert_eq!(format_desktop_mode_osd("GAME", UiLocale::ZhCn).2, "游戏模式");
            assert_eq!(format_desktop_mode_osd("meeting", UiLocale::EnUs).2, "Presentation");
            assert_eq!(format_desktop_mode_osd("battery", UiLocale::ZhCn).2, "节能模式");
            assert_eq!(format_desktop_mode_osd("RESTORE", UiLocale::ZhCn).2, "已恢复先前模式");
            assert_eq!(format_desktop_mode_osd("custom-xyz", UiLocale::EnUs).2, "Updated");
        });
    }

    #[test]
    fn desktop_mode_osd_replaces_timer_and_keeps_click_through_guard() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OsdDesktopModeTimerUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

            osd.show_desktop_mode("gaming", UiLocale::ZhCn);
            assert!(osd.is_active());
            assert!(osd.hide_timer.borrow().is_some());
            assert!(!osd.pill.can_target());
            let seq1 = osd.unmap_seq.get();

            osd.show_desktop_mode("eco", UiLocale::ZhCn);
            assert!(osd.is_active());
            assert_eq!(osd.unmap_seq.get(), seq1.wrapping_add(1));
            assert_eq!(osd.value_label.text().as_str(), "节能模式");
            assert!(!osd.swatch_dot.property::<bool>("visible"));

            osd.hide_immediately();
            assert!(!osd.is_active());
            assert!(osd.hide_timer.borrow().is_none());
            osd.window.set_visible(false);
        });
    }

    #[test]
    fn stage_osd_projection_preserves_tone_progress_swatch_and_single_language_copy() {
        crate::run_on_gtk_test_thread(|| {
            let overamp = project_osd_payload_to_stage(
                &OsdPayload::Volume {
                    percent: 125,
                    muted: false,
                    device_label: Some("PipeWire".to_string()),
                },
                UiLocale::ZhCn,
                1080,
                1400,
            );
            assert_eq!(overamp.tone, StageOsdTone::Warn);
            assert_eq!(overamp.value_label.as_deref(), Some("125%"));
            assert!((overamp.progress.unwrap() - (125.0 / 150.0)).abs() < 1e-4);

            let swatch = project_osd_payload_to_stage(
                &OsdPayload::Custom {
                    icon: "color-swatch:#39C5BB".to_string(),
                    label: "已复制 #39C5BB".to_string(),
                    progress: None,
                },
                UiLocale::ZhCn,
                1080,
                1400,
            );
            assert_eq!(swatch.swatch_rgb, Some([0x39, 0xC5, 0xBB]));
            assert_eq!(swatch.progress, None);

            let mode = project_desktop_mode_to_stage_osd("focus", UiLocale::EnUs, 1440, 1400);
            assert_eq!(mode.title, "Desktop Mode");
            assert_eq!(mode.value_label.as_deref(), Some("Focus"));
            assert_eq!(mode.bottom_margin_px, compute_osd_bottom_margin(1440));
        });
    }
}
