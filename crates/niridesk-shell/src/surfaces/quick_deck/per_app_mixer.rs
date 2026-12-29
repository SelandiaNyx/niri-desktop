//! Collapsible Per-App PipeWire Volume Mixer (`sink-inputs`) for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Expandable `apps_expand_btn` pill (showing active stream count) and collapsible `apps_revealer`
//!   listing every active PipeWire `SinkInputInfo` stream.
//! - Per-stream row: symbolic icon fallback, `.nd-user-content` application label, mute toggle,
//!   quick sink-cycle/move button (enabled when `>= 2` output sinks exist), volume slider
//!   (`0..=100%` or `0..=150%` over-amplification ceiling), and `tnum` percentage label.
//! - Structural signature hashing (`compute_mixer_structure_signature`) so rapid slider drags
//!   update values/icons in-place without tearing down focused widgets or losing pointer capture.
//! - Graceful localized empty state when no application audio streams are active.
//!
//! ## What This Module Does NOT Own
//! - `pactl` / PipeWire execution (`niridesk-sys/src/audio.rs` & `backend/audio_brightness.rs`),
//!   master output volume/sink selector (`audio_brightness.rs`), or accordion coordination (`mod.rs`).
//!
//! ## Safety & Isolation Boundaries
//! - Uses `suppress_signals` guard around programmatic widget updates to prevent event feedback loops.
//! - Dynamic application names are marked `.nd-user-content` so strict `ZhCn`/`EnUs` copy auditing
//!   remains exact while static UI labels and tooltips stay 100% single-language.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::audio_targets::Targets;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::audio::AudioAction;
use niridesk_sys::{AudioController, SinkInfo, SinkInputInfo};

use super::audio_brightness::{DECK_VOL_MAX_PCT, clamp_deck_volume_pct};
use super::{set_accessible_tooltip, set_active_class};
use crate::state::ShellModel;
use crate::surfaces::clear_box_children;
use crate::surfaces::mpris_shared::sanitize_mpris_text;

const MAX_STREAM_APP_CHARS: usize = 48;
const MAX_STREAM_MEDIA_CHARS: usize = 32;

struct StreamRowWidgets {
    mute_btn: gtk4::Button,
    scale: gtk4::Scale,
    val_lbl: gtk4::Label,
    move_btn: gtk4::Button,
    next_sink_name: Rc<RefCell<Option<String>>>,
}

/// Collapsible per-application PipeWire stream mixer nested under Quick Deck's audio card.
pub(super) struct PerAppMixerSection {
    pub expand_btn: gtk4::Button,
    pub revealer: gtk4::Revealer,
    list_box: gtk4::Box,
    rows: RefCell<HashMap<u32, StreamRowWidgets>>,
    structure_sig: Cell<u64>,
    suppress_signals: Rc<Cell<bool>>,
    targets: Targets,
}

impl PerAppMixerSection {
    pub(super) fn build(model: &ShellModel, targets: Targets) -> Self {
        let loc = model.locale();
        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };

        let expand_btn = gtk4::Button::with_label(&format_mixer_toggle_label(
            model.audio.sink_inputs.len(),
            loc,
        ));
        expand_btn.add_css_class("nd-chip");
        expand_btn.set_cursor_from_name(Some("pointer"));
        expand_btn.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);

        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(rev_dur);
        revealer.set_reveal_child(false);

        let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        list_box.set_margin_top(4);
        revealer.set_child(Some(&list_box));

        Self {
            expand_btn,
            revealer,
            list_box,
            rows: RefCell::new(HashMap::new()),
            structure_sig: Cell::new(0),
            suppress_signals: Rc::new(Cell::new(false)),
            targets,
        }
    }

    pub(super) fn set_reduced_motion(&self, reduced_motion: bool) {
        self.revealer
            .set_transition_duration(if reduced_motion { 0 } else { 150 });
    }

    pub(super) fn set_expanded(&self, open: bool) {
        self.revealer.set_reveal_child(open);
        self.expand_btn
            .update_state(&[gtk4::accessible::State::Expanded(Some(open))]);
        set_active_class(&self.expand_btn, open);
    }

    /// Update the `expand_btn` label, active state, and live slider values without rebuilding rows.
    pub(super) fn sync_values_only(&self, model: &ShellModel) {
        let loc = model.locale();
        let inputs = &model.audio.sink_inputs;
        let sinks = &model.audio.sinks;
        let max_vol = if model.audio.overamp_enabled {
            f64::from(DECK_VOL_MAX_PCT)
        } else {
            100.0
        };

        self.expand_btn
            .set_label(&format_mixer_toggle_label(inputs.len(), loc));
        set_accessible_tooltip(
            &self.expand_btn,
            tr(loc, "展开应用独立音量混音器", "Toggle Per-App Volume Mixer"),
        );

        let rows = self.rows.borrow();
        self.suppress_signals.set(true);
        for stream in inputs {
            let Some(row) = rows.get(&stream.index) else {
                continue;
            };
            let vol_pct = clamp_deck_volume_pct(f64::from(stream.volume_percent));
            row.scale.set_range(0.0, max_vol);
            row.scale.set_sensitive(
                self.targets
                    .enabled(AudioAction::StreamVolume(stream.index, 0)),
            );
            row.mute_btn.set_sensitive(
                self.targets
                    .enabled(AudioAction::StreamMute(stream.index, false)),
            );
            if !row.scale.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                row.scale.set_value(f64::from(vol_pct));
                let label = if model.ephemeral {
                    format!("{vol_pct}%")
                } else {
                    model
                        .audio
                        .stream_level(stream.index)
                        .map_or_else(|| "—".to_string(), |pct| format!("{pct}%"))
                };
                row.val_lbl.set_text(&label);
            }
            row.mute_btn.set_icon_name(if stream.muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
            set_active_class(&row.mute_btn, stream.muted);

            let next_sink = AudioController::next_sink_for_input(sinks, stream.sink_index);
            *row.next_sink_name.borrow_mut() = next_sink.map(|s| s.name.clone());
            row.move_btn.set_sensitive(next_sink.is_some_and(|sink| {
                self.targets
                    .enabled(AudioAction::MoveStream(stream.index, sink.name.clone()))
            }));
        }
        self.suppress_signals.set(false);
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.set_reduced_motion(model.theme.reduced_motion);

        let inputs = &model.audio.sink_inputs;
        let sinks = &model.audio.sinks;
        let mut hasher = DefaultHasher::new();
        compute_mixer_structure_signature(inputs, sinks, model.audio.overamp_enabled, loc)
            .hash(&mut hasher);
        for stream in inputs.iter().take(16) {
            model.audio.stream_identity(stream.index).hash(&mut hasher);
        }
        let sig = hasher.finish();

        if self.structure_sig.get() != sig {
            self.structure_sig.set(sig);
            self.rows.borrow_mut().clear();
            clear_box_children(&self.list_box);

            if inputs.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "暂无正在播放的应用音频流",
                    "No active app audio streams",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                self.list_box.append(&empty);
            } else {
                let mut rows_map = self.rows.borrow_mut();
                for stream in inputs.iter().take(16) {
                    let (row_box, widgets) = build_stream_row(
                        stream,
                        sinks,
                        model.audio.overamp_enabled,
                        loc,
                        &self.suppress_signals,
                        &self.targets,
                    );
                    rows_map.insert(stream.index, widgets);
                    self.list_box.append(&row_box);
                }
            }
        }

        self.sync_values_only(model);
    }

    /// Expose active rendered row count for tests.
    #[cfg(test)]
    pub(super) fn rendered_stream_count(&self) -> usize {
        self.rows.borrow().len()
    }
}

fn build_stream_row(
    stream: &SinkInputInfo,
    sinks: &[SinkInfo],
    overamp: bool,
    loc: UiLocale,
    suppress_signals: &Rc<Cell<bool>>,
    targets: &Targets,
) -> (gtk4::Box, StreamRowWidgets) {
    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    row.add_css_class("nd-bento-card");

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let icon = gtk4::Image::from_icon_name(
        stream
            .icon_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("audio-x-generic-symbolic"),
    );
    icon.set_pixel_size(16);

    let title_text = format_stream_display_name(stream);
    let name_lbl = gtk4::Label::new(Some(&title_text));
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_xalign(0.0);
    name_lbl.set_hexpand(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_lbl.set_max_width_chars(24);

    let mute_btn = gtk4::Button::from_icon_name(if stream.muted {
        "audio-volume-muted-symbolic"
    } else {
        "audio-volume-high-symbolic"
    });
    mute_btn.add_css_class("nd-icon-btn");
    mute_btn.set_cursor_from_name(Some("pointer"));
    set_active_class(&mute_btn, stream.muted);
    set_accessible_tooltip(&mute_btn, tr(loc, "切换应用静音", "Toggle App Mute"));
    {
        let target = targets.clone();
        let sup = Rc::clone(suppress_signals);
        let idx = stream.index;
        mute_btn.connect_clicked(move |btn| {
            if sup.get() {
                return;
            }
            let next_muted = !btn.has_css_class("active");
            target.submit(AudioAction::StreamMute(idx, next_muted));
        });
    }

    let next_sink = AudioController::next_sink_for_input(sinks, stream.sink_index);
    let next_sink_name = Rc::new(RefCell::new(next_sink.map(|s| s.name.clone())));
    let move_btn = gtk4::Button::from_icon_name("audio-card-symbolic");
    move_btn.add_css_class("nd-icon-btn");
    move_btn.set_cursor_from_name(Some("pointer"));
    move_btn.set_sensitive(next_sink.is_some());
    set_accessible_tooltip(&move_btn, tr(loc, "切换输出设备", "Cycle Output Device"));
    {
        let target = targets.clone();
        let next = Rc::clone(&next_sink_name);
        let idx = stream.index;
        move_btn.connect_clicked(move |_| {
            if let Some(sink_name) = next.borrow().clone() {
                target.submit(AudioAction::MoveStream(idx, sink_name));
            }
        });
    }

    top.append(&icon);
    top.append(&name_lbl);
    top.append(&mute_btn);
    top.append(&move_btn);

    let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vol_pct = clamp_deck_volume_pct(f64::from(stream.volume_percent));
    let max_vol = if overamp {
        f64::from(DECK_VOL_MAX_PCT)
    } else {
        100.0
    };
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, max_vol, 1.0);
    scale.add_css_class("nd-tactile-slider");
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_cursor_from_name(Some("pointer"));
    scale.set_value(f64::from(vol_pct));
    set_accessible_tooltip(&scale, tr(loc, "应用音量", "Application Volume"));
    let idx = stream.index;
    targets.wire_level(&scale, suppress_signals, move |pct| {
        AudioAction::StreamVolume(idx, pct)
    });
    let val_lbl = gtk4::Label::new(Some(&format!("{vol_pct}%")));
    val_lbl.add_css_class("nd-telemetry-value");
    val_lbl.add_css_class("nd-caption");
    val_lbl.set_width_chars(4);

    bot.append(&scale);
    bot.append(&val_lbl);

    row.append(&top);
    row.append(&bot);

    (
        row,
        StreamRowWidgets {
            mute_btn,
            scale,
            val_lbl,
            move_btn,
            next_sink_name,
        },
    )
}

/// Format a pure single-language toggle chip label for the collapsible per-app mixer.
pub(super) fn format_mixer_toggle_label(stream_count: usize, loc: UiLocale) -> String {
    if stream_count == 0 {
        tr(loc, "应用", "Apps").to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("应用 {stream_count}"),
            UiLocale::EnUs => format!("Apps {stream_count}"),
        }
    }
}

/// Derive a bounded, Bidi/control-sanitized display label for a PipeWire `sink-input`,
/// preferring `app_name` and falling back to `binary_name` or raw stream index.
pub(super) fn format_stream_display_name(stream: &SinkInputInfo) -> String {
    let app = sanitize_mpris_text(&stream.app_name, MAX_STREAM_APP_CHARS);
    let base = if !app.is_empty() {
        app
    } else if let Some(bin) = stream
        .binary_name
        .as_deref()
        .map(|b| sanitize_mpris_text(b, MAX_STREAM_APP_CHARS))
        .filter(|b| !b.is_empty())
    {
        bin
    } else {
        return format!("#{}", stream.index);
    };
    if let Some(ref media) = stream.media_name {
        let m = sanitize_mpris_text(media, MAX_STREAM_MEDIA_CHARS);
        if !m.is_empty() && !m.eq_ignore_ascii_case(&base) {
            return format!("{base} · {m}");
        }
    }
    base
}

/// Hash only the structural identity of active streams & sinks so dragging a volume slider
/// updates values in-place instead of destroying and recreating focused GTK rows.
pub(super) fn compute_mixer_structure_signature(
    inputs: &[SinkInputInfo],
    sinks: &[SinkInfo],
    overamp: bool,
    loc: UiLocale,
) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    overamp.hash(&mut h);
    sinks.len().hash(&mut h);
    for s in sinks {
        s.index.hash(&mut h);
        s.name.hash(&mut h);
    }
    inputs.len().hash(&mut h);
    for input in inputs.iter().take(16) {
        input.index.hash(&mut h);
        input.sink_index.hash(&mut h);
        input.app_name.hash(&mut h);
        input.binary_name.hash(&mut h);
        input.media_name.hash(&mut h);
        input.icon_name.hash(&mut h);
        input.corked.hash(&mut h);
    }
    h.finish()
}
