//! Audio Output & Display Brightness Sliders Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Master volume slider (`0..=100%` or `0..=150%` over-amplification), mute toggle button,
//!   `150%` overamp chip, and collapsible inline PipeWire output sink selector (`sink_revealer`).
//! - Hardware/DDC brightness slider (gracefully disabled when no backlight is detected) and
//!   Hardware Night Light kelvin toggle chip.
//! - One-click deep-jump buttons closing Quick Deck and routing directly into Studio's
//!   `AudioCapture` (`"audio-master"`) and `DisplayInput` (`"display-luminance"`) cards.
//!
//! ## What This Module Does NOT Own
//! - PipeWire `wpctl`/`pactl` or `ddcutil`/sysfs execution (`backend/`), or Layer-Shell surface
//!   lifecycle (`daemon/`).

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::audio_targets::Targets;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{SinkInfo, audio::AudioAction};
use tokio::sync::mpsc::UnboundedSender;

use super::per_app_mixer::PerAppMixerSection;
use super::{
    apply_expander_pair, build_studio_jump_button, make_ellipsized_list_row,
    set_accessible_tooltip, set_active_class,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::clear_box_children;
use crate::surfaces::mpris_shared::sanitize_mpris_text;

pub(super) const DECK_VOL_MIN_PCT: u16 = 0;
pub(super) const DECK_VOL_MAX_PCT: u16 = 150;
pub(super) const DECK_BRIGHT_MIN_PCT: u8 = 1;
pub(super) const DECK_BRIGHT_MAX_PCT: u8 = 100;
pub(super) const DECK_BRIGHT_FALLBACK_PCT: u8 = 50;
const MAX_SINK_LABEL_CHARS: usize = 64;

/// Clamp a raw Quick Deck volume slider value into `0..=150`, mapping non-finite inputs to `0`.
pub(super) fn clamp_deck_volume_pct(raw: f64) -> u16 {
    if !raw.is_finite() {
        return DECK_VOL_MIN_PCT;
    }
    raw.round()
        .clamp(f64::from(DECK_VOL_MIN_PCT), f64::from(DECK_VOL_MAX_PCT)) as u16
}

/// Clamp a raw Quick Deck brightness slider value into `1..=100`, mapping non-finite inputs to `50`.
pub(super) fn clamp_deck_brightness_pct(raw: f64) -> u8 {
    if !raw.is_finite() {
        return DECK_BRIGHT_FALLBACK_PCT;
    }
    raw.round().clamp(
        f64::from(DECK_BRIGHT_MIN_PCT),
        f64::from(DECK_BRIGHT_MAX_PCT),
    ) as u8
}

/// Sanitize an untrusted PipeWire sink display label while leaving raw `sink.name` untouched for
/// IPC actions. Returns `(row_text, is_user_content)`.
pub(super) fn format_sink_row_label(sink: &SinkInfo, loc: UiLocale) -> (String, bool) {
    let bullet = if sink.is_default { "● " } else { "○ " };
    let vol = clamp_deck_volume_pct(f64::from(sink.volume_percent));
    let desc = sanitize_mpris_text(&sink.description, MAX_SINK_LABEL_CHARS);
    if !desc.is_empty() {
        return (format!("{bullet}{desc} ({vol}%)"), true);
    }
    let name_fallback = sanitize_mpris_text(&sink.name, MAX_SINK_LABEL_CHARS);
    if !name_fallback.is_empty() {
        return (format!("{bullet}{name_fallback} ({vol}%)"), true);
    }
    let generic = tr(loc, "默认音频输出通道", "Default Audio Output");
    (format!("{bullet}{generic} ({vol}%)"), false)
}

/// Tactile Audio Volume + Display Brightness card with mic mute pill, inline sink selector,
/// collapsible per-app mixer, and Studio deep-jumps.
pub(super) struct AudioBrightnessSection {
    pub card: gtk4::Box,
    pub vol_mute_btn: gtk4::Button,
    pub mic_mute_btn: gtk4::Button,
    pub vol_scale: gtk4::Scale,
    pub vol_value_label: gtk4::Label,
    pub overamp_btn: gtk4::Button,
    pub sink_expand_btn: gtk4::Button,
    pub audio_studio_btn: gtk4::Button,
    pub sink_revealer: gtk4::Revealer,
    pub per_app_mixer: PerAppMixerSection,
    sink_list_box: gtk4::Box,
    pub bright_scale: gtk4::Scale,
    pub bright_value_label: gtk4::Label,
    pub night_light_btn: gtk4::Button,
    pub display_studio_btn: gtk4::Button,
    suppress_slider_signals: Rc<Cell<bool>>,
    sink_sig: Cell<u64>,
    targets: Targets,
}

impl AudioBrightnessSection {
    pub(super) fn build(
        model: &ShellModel,
        gap: i32,
        sub_gap: i32,
        jump_icon: &str,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let targets = Targets::new(model, ui_tx.clone());
        let suppress_slider_signals = Rc::new(Cell::new(false));
        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, gap.min(10));
        card.add_css_class("nd-bento-card");

        // Row 1: Volume Mute + Slider + Value + 150% Overamp + Sink Expander + Studio Card Jump
        let vol_row = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        let vol_mute_btn = gtk4::Button::from_icon_name("audio-volume-high-symbolic");
        vol_mute_btn.add_css_class("nd-icon-btn");
        vol_mute_btn.set_cursor_from_name(Some("pointer"));
        {
            let out = targets.clone();
            vol_mute_btn.connect_clicked(move |_| out.submit(AudioAction::ToggleOutput));
        }

        let vol_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
        vol_scale.add_css_class("nd-tactile-slider");
        vol_scale.set_draw_value(false);
        vol_scale.set_hexpand(true);
        vol_scale.set_cursor_from_name(Some("pointer"));
        targets.wire_level(
            &vol_scale,
            &suppress_slider_signals,
            AudioAction::OutputVolume,
        );
        let vol_value_label = gtk4::Label::new(Some("—"));
        vol_value_label.add_css_class("nd-telemetry-value");
        vol_value_label.set_width_chars(4);

        let mic_mute_btn = gtk4::Button::from_icon_name("microphone-sensitivity-high-symbolic");
        mic_mute_btn.add_css_class("nd-icon-btn");
        mic_mute_btn.set_cursor_from_name(Some("pointer"));
        {
            let mic = targets.clone();
            mic_mute_btn.connect_clicked(move |_| mic.submit(AudioAction::ToggleInput));
        }

        let overamp_btn = gtk4::Button::with_label("150%");
        overamp_btn.add_css_class("nd-chip");
        overamp_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            let scale_weak = vol_scale.downgrade();
            let sup = Rc::clone(&suppress_slider_signals);
            overamp_btn.connect_clicked(move |btn| {
                if sup.get() {
                    return;
                }
                let next = !btn.has_css_class("active");
                if let Some(scale_ref) = scale_weak.upgrade() {
                    sup.set(true);
                    scale_ref.set_range(0.0, if next { 150.0 } else { 100.0 });
                    sup.set(false);
                }
                let _ = tx.send(UiEvent::SetOveramp(next));
            });
        }

        let per_app_mixer = PerAppMixerSection::build(model, targets.clone());

        let sink_expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        sink_expand_btn.add_css_class("nd-icon-btn");
        sink_expand_btn.set_cursor_from_name(Some("pointer"));

        let audio_studio_btn =
            build_studio_jump_button(jump_icon, StudioTab::AudioCapture, "audio-master", &ui_tx);

        let sink_revealer = gtk4::Revealer::new();
        sink_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        sink_revealer.set_transition_duration(rev_dur);
        sink_revealer.set_reveal_child(false);
        let sink_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        sink_revealer.set_child(Some(&sink_list_box));

        vol_row.append(&vol_mute_btn);
        vol_row.append(&vol_scale);
        vol_row.append(&vol_value_label);
        vol_row.append(&audio_studio_btn);

        let audio_tools_row = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        audio_tools_row.append(&mic_mute_btn);
        audio_tools_row.append(&overamp_btn);
        let tools_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        tools_spacer.set_hexpand(true);
        audio_tools_row.append(&tools_spacer);
        audio_tools_row.append(&per_app_mixer.expand_btn);
        audio_tools_row.append(&sink_expand_btn);

        card.append(&vol_row);
        card.append(&audio_tools_row);
        card.append(&sink_revealer);
        card.append(&per_app_mixer.revealer);

        // Row 2: Brightness Icon + Slider + Value + Night Light Chip + Studio Display Jump
        let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, sub_gap);
        let bright_icon = gtk4::Image::from_icon_name("display-brightness-symbolic");
        bright_icon.set_pixel_size(16);
        bright_icon.set_margin_start(6);
        bright_icon.set_margin_end(6);

        let bright_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 100.0, 1.0);
        bright_scale.add_css_class("nd-tactile-slider");
        bright_scale.set_draw_value(false);
        bright_scale.set_hexpand(true);
        bright_scale.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            let sup = Rc::clone(&suppress_slider_signals);
            bright_scale.connect_value_changed(move |scale| {
                if sup.get() {
                    return;
                }
                let pct = clamp_deck_brightness_pct(scale.value());
                let _ = tx.send(UiEvent::SetBrightnessPercent(pct));
            });
        }

        let bright_value_label = gtk4::Label::new(Some("100%"));
        bright_value_label.add_css_class("nd-telemetry-value");
        bright_value_label.set_width_chars(4);

        let night_light_btn = gtk4::Button::with_label(tr(loc, "4200K 夜览", "4200K Warm"));
        night_light_btn.add_css_class("nd-chip");
        night_light_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            night_light_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleNightLight);
            });
        }

        let display_studio_btn = build_studio_jump_button(
            jump_icon,
            StudioTab::DisplayInput,
            "display-luminance",
            &ui_tx,
        );

        bright_row.append(&bright_icon);
        bright_row.append(&bright_scale);
        bright_row.append(&bright_value_label);
        bright_row.append(&night_light_btn);
        bright_row.append(&display_studio_btn);
        card.append(&bright_row);

        Self {
            card,
            vol_mute_btn,
            mic_mute_btn,
            vol_scale,
            vol_value_label,
            overamp_btn,
            sink_expand_btn,
            audio_studio_btn,
            sink_revealer,
            per_app_mixer,
            sink_list_box,
            bright_scale,
            bright_value_label,
            night_light_btn,
            display_studio_btn,
            suppress_slider_signals,
            sink_sig: Cell::new(0),
            targets,
        }
    }

    pub(super) fn set_spacing(&self, gap: i32) {
        self.card.set_spacing(gap.min(10));
    }

    pub(super) fn set_reduced_motion(&self, reduced_motion: bool) {
        self.sink_revealer
            .set_transition_duration(if reduced_motion { 0 } else { 150 });
        self.per_app_mixer.set_reduced_motion(reduced_motion);
    }

    pub(super) fn set_sink_expanded(&self, open: bool) {
        apply_expander_pair(&self.sink_revealer, &self.sink_expand_btn, open);
    }

    pub(super) fn set_apps_expanded(&self, open: bool) {
        self.per_app_mixer.set_expanded(open);
    }

    /// Lightweight slider/mute/overamp update during rapid drag or key step events without tearing down sink lists.
    pub(super) fn sync_sliders_only(&self, model: &ShellModel) {
        let loc = model.locale();
        self.suppress_slider_signals.set(true);
        let vol_pct = clamp_deck_volume_pct(f64::from(model.snapshot.audio_volume_percent));
        let bright_pct = clamp_deck_brightness_pct(f64::from(model.snapshot.brightness_percent));
        let max_vol = if model.audio.overamp_enabled || (model.ephemeral && vol_pct > 100) {
            f64::from(DECK_VOL_MAX_PCT)
        } else {
            100.0
        };
        self.vol_scale.set_range(0.0, max_vol);
        let output = self.targets.enabled(AudioAction::ToggleOutput);
        let mic = self.targets.enabled(AudioAction::ToggleInput);
        self.vol_scale
            .set_sensitive(self.targets.enabled(AudioAction::OutputVolume(0)));
        self.vol_mute_btn.set_sensitive(output);
        self.mic_mute_btn.set_sensitive(mic);
        if !self
            .vol_scale
            .state_flags()
            .contains(gtk4::StateFlags::ACTIVE)
        {
            self.vol_scale.set_value(f64::from(vol_pct));
        }
        self.bright_scale.set_value(f64::from(bright_pct));
        set_active_class(&self.overamp_btn, model.audio.overamp_enabled);
        self.suppress_slider_signals.set(false);

        if output {
            let reported = if model.ephemeral {
                vol_pct
            } else {
                model.snapshot.audio_volume_percent
            };
            self.vol_value_label.set_text(&format!("{reported}%"));
        } else {
            self.vol_value_label.set_text("—");
        }
        self.vol_mute_btn.set_icon_name(if !output {
            "dialog-question-symbolic"
        } else if model.snapshot.audio_muted {
            "audio-volume-muted-symbolic"
        } else {
            "audio-volume-high-symbolic"
        });
        self.mic_mute_btn.set_icon_name(if !mic {
            "dialog-question-symbolic"
        } else if model.snapshot.mic_muted {
            "microphone-sensitivity-muted-symbolic"
        } else {
            "microphone-sensitivity-high-symbolic"
        });
        set_active_class(&self.mic_mute_btn, model.snapshot.mic_muted);
        set_accessible_tooltip(
            &self.mic_mute_btn,
            if !mic {
                tr(loc, "没有默认麦克风", "No default microphone")
            } else if model.snapshot.mic_muted {
                tr(loc, "取消麦克风静音", "Unmute Microphone")
            } else {
                tr(loc, "静音麦克风", "Mute Microphone")
            },
        );
        set_accessible_tooltip(
            &self.vol_mute_btn,
            if output {
                tr(loc, "静音切换", "Toggle Mute")
            } else {
                tr(loc, "没有默认音频输出", "No default audio output")
            },
        );
        set_accessible_tooltip(&self.vol_scale, tr(loc, "系统音量", "System Volume"));
        self.per_app_mixer.sync_values_only(model);

        self.bright_scale.set_sensitive(model.brightness_available);
        if model.brightness_available {
            self.bright_value_label.set_text(&format!("{bright_pct}%"));
            set_accessible_tooltip(
                &self.bright_scale,
                tr(loc, "调节屏幕亮度", "Display Brightness"),
            );
        } else {
            self.bright_value_label.set_text("--%");
            set_accessible_tooltip(
                &self.bright_scale,
                tr(loc, "无可调背光设备", "No adjustable backlight"),
            );
        }
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        self.targets.update(model);
        let loc = model.locale();
        self.set_reduced_motion(model.theme.reduced_motion);

        set_accessible_tooltip(
            &self.overamp_btn,
            tr(loc, "切换 150% 超幅音量上限", "Toggle 150% Overamp Limit"),
        );
        set_accessible_tooltip(
            &self.sink_expand_btn,
            tr(loc, "展开音频输出设备", "Audio Output Devices"),
        );
        set_accessible_tooltip(
            &self.audio_studio_btn,
            tr(
                loc,
                "前往 Studio 主音量、声道平衡与麦克风控制",
                "Open Studio Master Volume & Device Control",
            ),
        );
        let nl_tip = match loc {
            UiLocale::ZhCn => format!("切换 {}K 硬件护眼夜览", model.night_light_kelvin),
            UiLocale::EnUs => format!("Toggle {}K Night Light", model.night_light_kelvin),
        };
        set_accessible_tooltip(&self.night_light_btn, &nl_tip);
        set_accessible_tooltip(
            &self.display_studio_btn,
            tr(
                loc,
                "前往 Studio 亮度与护眼夜灯",
                "Open Studio Brightness & Night Light",
            ),
        );

        self.sync_sliders_only(model);
        self.per_app_mixer.sync_from_model(model);
        set_active_class(&self.night_light_btn, model.night_light_enabled);
        let nl_lbl = match loc {
            UiLocale::ZhCn => format!("{}K 夜览", model.night_light_kelvin),
            UiLocale::EnUs => format!("{}K Warm", model.night_light_kelvin),
        };
        self.night_light_btn.set_label(&nl_lbl);

        // Rebuild inline PipeWire sink picker only when sink list or locale changes
        let sink_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            model.audio.sinks.len().hash(&mut h);
            for sink in &model.audio.sinks {
                sink.name.hash(&mut h);
                model
                    .audio
                    .prepare_audio(AudioAction::SelectOutput(sink.name.clone()))
                    .ok()
                    .hash(&mut h);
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
                    "未检测到音频输出设备",
                    "No audio output devices",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                self.sink_list_box.append(&empty);
            } else {
                for sink in model.audio.sinks.iter().take(12) {
                    let (row_text, is_user_content) = format_sink_row_label(sink, loc);
                    let row_btn = make_ellipsized_list_row(&row_text);
                    if is_user_content {
                        row_btn.add_css_class("nd-user-content");
                    }
                    set_active_class(&row_btn, sink.is_default);
                    self.targets.bind_output(&row_btn, sink.name.clone());
                    self.sink_list_box.append(&row_btn);
                }
            }
        }
    }
}
