//! Domain 4 — Modular 4-Sub-Tab Audio, Codec, Anti-Crackle & Media Capture Workspace
//! (`StudioTab::AudioCapture`):
//!
//! Assembles Domain 4 as a 4-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//! editorial hero banner, preserving `build_audio_capture_domain` signature 100% compatible with
//! `window.rs`:
//! 1. Sub-tab `"devices"` (`设备与配置文件` / `Devices & Profiles`, `devices_profiles.rs`):
//!    - `"audio-master"`: PipeWire output sinks, microphone sources, master/mic levels & 150% over-amp.
//!    - `"audio-card-profiles"`: Dynamic `pactl -f json list cards` profile switcher & Bluetooth
//!      codec selector (`LDAC`, `aptX`, `AAC`, `SBC-XQ`, `SBC`, `HFP`, Pro Audio, HDMI/DP).
//!    - `"audio-echo-cancel"`: Isolated PipeWire built-in WebRTC echo-cancel / noise-suppression
//!      drop-in (`52-niridesk-echo-cancel.conf`) + read-only `EasyEffects` detection.
//! 2. Sub-tab `"mixer"` (`混音与防爆音护盾` / `Mixer & Anti-Crackle`, `mixer_guard/`):
//!    - `"audio-input-quantum"`: PipeWire clock quantum (`Auto`, `256`, `512`, `1024`) + universal
//!      high-rate USB (`>= 96 kHz`) & Wine/game (`512/48000`) anti-crackle guard.
//!    - `"audio-mixer"`: Live per-application playback stream mixer & output sink routing.
//! 3. Sub-tab `"capture"` (`截图与硬件录屏` / `Capture & Recording`, `capture_record.rs`):
//!    - `"capture-center"`: Native `niridesk-capture` screenshots + hardware-accelerated MP4 recorder.
//! 4. Sub-tab `"ocr-colors"` (`识字与取色历史` / `OCR & Color Swatches`, `ocr_colors.rs`):
//!    - `"capture-ocr-swatches"`: Offline `niridesk-capture` / `tesseract` OCR & 24-color swatches.
//!
//! - **Does NOT own**: `domains/mod.rs`, `window.rs`, `search_jump.rs`, or `niridesk-sys` backends.
//! - **Visual grammar (P1 density pilot)**: every sub-tab uses the unified row grammar from
//!   `domains/mod.rs` — borderless hairline `build_list` + `build_list_row`, `build_segmented` for
//!   1-of-N choices, `build_disclosure` for secondary options, and `build_tile_grid` for responsive
//!   2-column layouts. Nested bordered `.nd-subcard` boxes are intentionally not used here. Shared
//!   compact helpers (icon-only mute toggles, ellipsizing dropdowns, note rows) live in this file.
//! - **Fault-isolation & lifecycle**: Each sub-tab owns an isolated `ScrolledWindow` registered via
//!   `coord.register_card_in_subtab`; a single `runtime.audio.subscribe()` stream feeds registered
//!   listeners and aborts cleanly on `outer_scroller.connect_destroy`.

mod capture_record;
mod devices_profiles;
mod media_privacy_ui;
mod mixer_guard;
mod ocr_colors;
mod screencast_control;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, pulse_library_version};

use crate::domains::{
    DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller, safe_icon,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) type SnapshotListener = Rc<dyn Fn(&AudioSnapshot)>;
pub(super) type OverampListener = Rc<dyn Fn(bool)>;
pub(super) type RefreshHookSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Weakly coupled coordinator shared across Domain 4 sub-tabs so changes in output devices,
/// card profiles, over-amplification, or echo-cancel stay synchronized without cross-module coupling.
#[derive(Clone)]
pub(super) struct AudioDomainShared {
    pub suppress_feedback: Rc<Cell<bool>>,
    pub snapshot_listeners: Rc<RefCell<Vec<SnapshotListener>>>,
    pub overamp_listeners: Rc<RefCell<Vec<OverampListener>>>,
    pub refresh_cards_hook: RefreshHookSlot,
}

impl AudioDomainShared {
    fn new() -> Self {
        Self {
            suppress_feedback: Rc::new(Cell::new(false)),
            snapshot_listeners: Rc::new(RefCell::new(Vec::new())),
            overamp_listeners: Rc::new(RefCell::new(Vec::new())),
            refresh_cards_hook: Rc::new(RefCell::new(None)),
        }
    }

    pub fn on_snapshot(&self, listener: SnapshotListener) {
        self.snapshot_listeners.borrow_mut().push(listener);
    }

    pub fn on_overamp(&self, listener: OverampListener) {
        self.overamp_listeners.borrow_mut().push(listener);
    }

    pub fn apply_snapshot(&self, snap: &AudioSnapshot) {
        self.suppress_feedback.set(true);
        let listeners: Vec<SnapshotListener> = self.snapshot_listeners.borrow().clone();
        for cb in listeners {
            cb(snap);
        }
        self.suppress_feedback.set(false);
    }

    pub fn notify_overamp(&self, enabled: bool) {
        let listeners: Vec<OverampListener> = self.overamp_listeners.borrow().clone();
        for cb in listeners {
            cb(enabled);
        }
    }

    pub fn trigger_cards_refresh(&self) {
        let cb_opt = self.refresh_cards_hook.borrow().clone();
        if let Some(cb) = cb_opt {
            cb();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AudioControlVisualState {
    pub muted: bool,
    pub overamp: bool,
    pub scale_opacity_pct: u8,
}

impl AudioControlVisualState {
    pub fn from_level(volume_percent: u16, muted: bool, track_overamp: bool) -> Self {
        Self {
            muted,
            overamp: track_overamp && volume_percent > 100,
            scale_opacity_pct: if muted { 45 } else { 100 },
        }
    }

    pub fn scale_opacity(self) -> f64 {
        f64::from(self.scale_opacity_pct) / 100.0
    }
}

pub(super) fn apply_mute_and_overamp_visuals(
    mute_widget: &impl IsA<gtk4::Widget>,
    scale: &gtk4::Scale,
    readout: &gtk4::Label,
    volume_percent: u16,
    muted: bool,
    track_overamp: bool,
) {
    let st = AudioControlVisualState::from_level(volume_percent, muted, track_overamp);
    scale.set_opacity(st.scale_opacity());
    if st.muted {
        mute_widget.add_css_class("active");
        readout.add_css_class("dim");
    } else {
        mute_widget.remove_css_class("active");
        readout.remove_css_class("dim");
    }
    if st.overamp {
        readout.add_css_class("nd-badge-warn");
    } else {
        readout.remove_css_class("nd-badge-warn");
    }
}

pub(super) fn clamp_volume_percent(raw: f64) -> u16 {
    if !raw.is_finite() {
        return 0;
    }
    raw.round().clamp(0.0, 150.0) as u16
}

pub(super) fn set_switch_pointer(sw: &gtk4::Switch) {
    set_pointer(sw);
}

// ============================================================================
// Compact Row-Grammar Helpers shared by all 4 audio sub-tabs
// ============================================================================
//
// WHY: every sub-tab now follows the unified T2a row grammar (`build_list` + `.nd-row`) instead of
// stacking full-width `.nd-subcard` banners. These helpers keep the icon-only mute toggles, compact
// ellipsizing dropdowns and inline note rows pixel-identical across devices, mixer, capture and OCR.

/// Which audio endpoint an icon-only mute toggle controls (drives icon + tooltip copy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MuteKind {
    Output,
    Microphone,
    Stream,
}

/// Symbolic icon for a mute toggle. Microphone uses the dedicated muted-sensitivity glyph so a
/// muted mic is never visually confused with a muted speaker.
pub(super) const fn mute_icon_name(kind: MuteKind, muted: bool) -> &'static str {
    match (kind, muted) {
        (MuteKind::Microphone, false) => "audio-input-microphone-symbolic",
        (MuteKind::Microphone, true) => "microphone-sensitivity-muted-symbolic",
        (_, false) => "audio-volume-high-symbolic",
        (_, true) => "audio-volume-muted-symbolic",
    }
}

/// Pure single-language tooltip / accessible label describing the action a click performs.
pub(super) fn mute_action_label(kind: MuteKind, muted: bool, loc: UiLocale) -> &'static str {
    match (kind, muted) {
        (MuteKind::Output, false) => tr(loc, "静音主输出", "Mute output"),
        (MuteKind::Output, true) => tr(loc, "取消主输出静音", "Unmute output"),
        (MuteKind::Microphone, false) => tr(loc, "静音麦克风", "Mute microphone"),
        (MuteKind::Microphone, true) => tr(loc, "取消麦克风静音", "Unmute microphone"),
        (MuteKind::Stream, false) => tr(loc, "静音该应用", "Mute this app"),
        (MuteKind::Stream, true) => tr(loc, "取消该应用静音", "Unmute this app"),
    }
}

/// Swap the glyph, tooltip and accessible label of an icon-only mute toggle in place.
/// Works for both `gtk4::Button` and `gtk4::ToggleButton` (subclass of `Button`).
pub(super) fn sync_mute_button(
    btn: &impl IsA<gtk4::Button>,
    kind: MuteKind,
    muted: bool,
    loc: UiLocale,
) {
    let fallback = if muted {
        "audio-volume-muted-symbolic"
    } else {
        "audio-volume-high-symbolic"
    };
    let img = safe_icon(Some(mute_icon_name(kind, muted)), fallback);
    img.set_pixel_size(16);
    let b = btn.upcast_ref::<gtk4::Button>();
    b.set_child(Some(&img));
    let tip = mute_action_label(kind, muted, loc);
    b.set_tooltip_text(Some(tip));
    b.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Compact `28px` icon-only mute button (`.nd-pill-btn.icon-only`).
pub(super) fn build_mute_button(kind: MuteKind, muted: bool, loc: UiLocale) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-pill-btn");
    btn.add_css_class("icon-only");
    btn.set_valign(gtk4::Align::Center);
    set_pointer(&btn);
    sync_mute_button(&btn, kind, muted, loc);
    btn
}

/// Compact `28px` icon-only mute toggle (`.nd-pill-btn.icon-only`, `:checked` == muted).
pub(super) fn build_mute_toggle(kind: MuteKind, muted: bool, loc: UiLocale) -> gtk4::ToggleButton {
    let btn = gtk4::ToggleButton::new();
    btn.add_css_class("nd-pill-btn");
    btn.add_css_class("icon-only");
    btn.set_valign(gtk4::Align::Center);
    btn.set_active(muted);
    set_pointer(&btn);
    sync_mute_button(&btn, kind, muted, loc);
    btn
}

/// Compact `28px` icon-only action button (refresh / copy / open folder) with a mandatory
/// single-language tooltip doubling as its accessible label.
pub(super) fn build_icon_pill(icon_name: &str, fallback: &str, tooltip: &str) -> gtk4::Button {
    let img = safe_icon(Some(icon_name), fallback);
    img.set_pixel_size(16);
    let btn = gtk4::Button::builder().child(&img).build();
    btn.add_css_class("nd-pill-btn");
    btn.add_css_class("icon-only");
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    set_pointer(&btn);
    btn
}

/// `DropDown` whose closed button ellipsizes long hardware/profile names at `max_chars` (so it never
/// widens its row or the Studio window), while the popup list still shows every full label.
pub(super) fn build_compact_dropdown(labels: &[String], max_chars: i32) -> gtk4::DropDown {
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let dd = gtk4::DropDown::from_strings(&refs);
    dd.set_valign(gtk4::Align::Center);

    let make_factory = |ellipsize: bool| {
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
                let lbl = gtk4::Label::new(None);
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_xalign(0.0);
                if ellipsize {
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_width_chars(1);
                    lbl.set_max_width_chars(max_chars.max(4));
                }
                item.set_child(Some(&lbl));
            }
        });
        factory.connect_bind(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
                && let Some(str_obj) = item.item().and_downcast::<gtk4::StringObject>()
                && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
            {
                lbl.set_text(&str_obj.string());
            }
        });
        factory
    };
    dd.set_factory(Some(&make_factory(true)));
    dd.set_list_factory(Some(&make_factory(false)));
    set_pointer(&dd);
    dd
}

/// Remove every child of a `.nd-list` after the first `keep` rows (e.g. preserve a pinned master
/// volume row while rebuilding the device rows below it).
pub(super) fn clear_list_after(list: &gtk4::Box, keep: usize) {
    let mut idx = 0_usize;
    let mut child = list.first_child();
    while let Some(c) = child {
        let next = c.next_sibling();
        if idx >= keep {
            list.remove(&c);
        }
        idx += 1;
        child = next;
    }
}

/// Calm inline caption row for empty / unavailable states inside a `.nd-list` (no giant empty box).
pub(super) fn build_list_note_row(text: &str) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nd-caption");
    lbl.set_wrap(true);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    // Bounded natural width so an empty-state note never forces a responsive grid to 1 column;
    // the label still wraps across the full allocated width.
    lbl.set_max_width_chars(NOTE_ROW_MAX_CHARS);
    row.append(&lbl);
    row
}

/// Natural-width cap (chars) for wrapping note-row captions.
const NOTE_ROW_MAX_CHARS: i32 = 40;

/// Attach an extra single-line caption under a [`crate::domains::ListRow`]'s title/subtitle column.
pub(super) fn append_row_caption(row: &crate::domains::ListRow, caption: &gtk4::Label) {
    caption.add_css_class("nd-caption");
    caption.set_halign(gtk4::Align::Fill);
    caption.set_xalign(0.0);
    caption.set_single_line_mode(true);
    caption.set_ellipsize(pango::EllipsizeMode::End);
    caption.set_width_chars(1);
    if let Some(col) = row.title.parent().and_downcast::<gtk4::Box>() {
        col.append(caption);
    }
}

fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 4] {
    [
        (
            "devices",
            tr(loc, "设备与配置文件", "Devices & Profiles"),
            "audio-card-symbolic",
        ),
        (
            "mixer",
            tr(loc, "混音与防爆音护盾", "Mixer & Anti-Crackle"),
            "multimedia-volume-control-symbolic",
        ),
        (
            "capture",
            tr(loc, "截图与硬件录屏", "Capture & Recording"),
            "camera-photo-symbolic",
        ),
        (
            "ocr-colors",
            tr(loc, "识字与取色历史", "OCR & Color Swatches"),
            "color-select-symbolic",
        ),
    ]
}

/// Short Context Bar status badge (`PipeWire · <volume>%`).
pub(super) fn format_audio_context_badge(volume_percent: u16) -> String {
    format!("PipeWire · {volume_percent}%")
}

/// Construct Domain 4 (`AudioCapture`) as a 4-sub-tab workspace wrapped in the outer viewport.
pub fn build_audio_capture_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let pa_ver = pulse_library_version();
    let active_vol = initial
        .audio_snapshot
        .active_sink()
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| s.volume_percent);

    let (devices_scroller, devices_page) = create_subtab_scroller();
    let (mixer_scroller, mixer_page) = create_subtab_scroller();
    let (capture_scroller, capture_page) = create_subtab_scroller();
    let (ocr_scroller, ocr_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            devices_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            mixer_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            capture_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            ocr_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(
        &format_audio_context_badge(active_vol),
        &subtabs,
        coord,
    );
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;
    // Full libpulse version lives in the tooltip so the short badge never crowds the sub-tab bar.
    let badge_tip = format!("PipeWire · libpulse {pa_ver}");
    hero_badge.set_tooltip_text(Some(&badge_tip));

    let shared = AudioDomainShared::new();

    // Sub-tab 1 ("devices"): Devices Routing + Card Profiles/BT Codecs + PipeWire Echo-Cancel
    let devices_card =
        devices_profiles::build_devices_routing_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "audio-master",
        &pane.switch_to,
        "devices",
        &devices_scroller,
        &devices_card,
    );
    devices_page.append(&devices_card);

    let profiles_card =
        devices_profiles::build_card_profiles_card(runtime, coord, &shared, loc);
    coord.register_card_in_subtab(
        "audio-card-profiles",
        &pane.switch_to,
        "devices",
        &devices_scroller,
        &profiles_card,
    );
    devices_page.append(&profiles_card);

    let echo_cancel_card =
        devices_profiles::build_echo_cancel_card(runtime, coord, &shared, loc);
    coord.register_card_in_subtab(
        "audio-echo-cancel",
        &pane.switch_to,
        "devices",
        &devices_scroller,
        &echo_cancel_card,
    );
    devices_page.append(&echo_cancel_card);

    // Sub-tab 2 ("mixer"): PipeWire Clock Quantum + Anti-Crackle Guard + Per-App Mixer
    let quantum_guard_card =
        mixer_guard::build_quantum_guard_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "audio-input-quantum",
        &pane.switch_to,
        "mixer",
        &mixer_scroller,
        &quantum_guard_card,
    );
    mixer_page.append(&quantum_guard_card);

    let mixer_card = mixer_guard::build_stream_mixer_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "audio-mixer",
        &pane.switch_to,
        "mixer",
        &mixer_scroller,
        &mixer_card,
    );
    mixer_page.append(&mixer_card);

    // Sub-tab 3 ("capture"): Region/Window/Screen Screenshots + VA-API Screen Recorder + Dynamic Cast
    let capture_card = capture_record::build_capture_record_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "capture-center",
        &pane.switch_to,
        "capture",
        &capture_scroller,
        &capture_card,
    );
    capture_page.append(&capture_card);

    let cast_card = screencast_control::build_screencast_control_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "capture-dynamic-cast",
        &pane.switch_to,
        "capture",
        &capture_scroller,
        &cast_card,
    );
    capture_page.append(&cast_card);

    let privacy_card = media_privacy_ui::build_media_privacy_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "audio-privacy-shield",
        &pane.switch_to,
        "capture",
        &capture_scroller,
        &privacy_card,
    );
    capture_page.append(&privacy_card);

    // Sub-tab 4 ("ocr-colors"): Offline Screen OCR + 24-Color Picked Swatches
    let ocr_colors_card = ocr_colors::build_ocr_colors_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "capture-ocr-swatches",
        &pane.switch_to,
        "ocr-colors",
        &ocr_scroller,
        &ocr_colors_card,
    );
    ocr_page.append(&ocr_colors_card);

    // Update context badge whenever an AudioSnapshot arrives
    {
        let hb = hero_badge;
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            if let Some(sink) = snap.active_sink() {
                hb.set_text(&format_audio_context_badge(sink.volume_percent));
            }
        }));
    }

    shared.apply_snapshot(&initial.audio_snapshot);

    {
        let shared_destroy = shared.clone();
        outer_scroller.connect_destroy(move |_| {
            shared_destroy.refresh_cards_hook.borrow_mut().take();
            shared_destroy.snapshot_listeners.borrow_mut().clear();
            shared_destroy.overamp_listeners.borrow_mut().clear();
        });
    }

    if !runtime.read_only_mode {
        let (mut rx, sub_handle) = {
            let _guard = runtime.tokio_rt.enter();
            runtime.audio.subscribe()
        };
        let sub_slot = Rc::new(RefCell::new(Some(sub_handle)));
        let sub_for_destroy = Rc::clone(&sub_slot);
        outer_scroller.connect_destroy(move |_| {
            if let Some(h) = sub_for_destroy.borrow_mut().take() {
                h.abort();
            }
        });

        let (tx_ui, mut rx_ui) = tokio::sync::mpsc::unbounded_channel::<AudioSnapshot>();
        runtime.tokio_rt.spawn(async move {
            while rx.changed().await.is_ok() {
                let snap = rx.borrow_and_update().clone();
                if tx_ui.send(snap).is_err() {
                    break;
                }
            }
        });

        let shared_ui = shared;
        let scroller_weak = outer_scroller.downgrade();
        let sub_keep = Rc::clone(&sub_slot);
        glib::MainContext::default().spawn_local(async move {
            let _keep_sub_alive = sub_keep;
            while let Some(snap) = rx_ui.recv().await {
                if scroller_weak.upgrade().is_none() {
                    break;
                }
                shared_ui.apply_snapshot(&snap);
            }
        });
    }

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_clamp_handles_bounds_and_non_finite() {
        assert_eq!(clamp_volume_percent(-12.0), 0);
        assert_eq!(clamp_volume_percent(99.6), 100);
        assert_eq!(clamp_volume_percent(210.0), 150);
        assert_eq!(clamp_volume_percent(f64::NAN), 0);
    }

    #[test]
    fn audio_mute_dimming_and_overamp_threshold_work_accurately() {
        let normal = AudioControlVisualState::from_level(100, false, true);
        assert!(!normal.muted);
        assert!(!normal.overamp);
        assert!((normal.scale_opacity() - 1.0).abs() < f64::EPSILON);

        let overamp = AudioControlVisualState::from_level(101, false, true);
        assert!(!overamp.muted);
        assert!(overamp.overamp);
        assert!((overamp.scale_opacity() - 1.0).abs() < f64::EPSILON);

        let muted_overamp = AudioControlVisualState::from_level(125, true, true);
        assert!(muted_overamp.muted);
        assert!(muted_overamp.overamp);
        assert!((muted_overamp.scale_opacity() - 0.45).abs() < f64::EPSILON);

        let mic_untracked = AudioControlVisualState::from_level(120, true, false);
        assert!(mic_untracked.muted);
        assert!(!mic_untracked.overamp);
        assert!((mic_untracked.scale_opacity() - 0.45).abs() < f64::EPSILON);
    }

    #[test]
    fn mute_toggle_icons_and_labels_are_distinct_and_single_language() {
        for kind in [MuteKind::Output, MuteKind::Microphone, MuteKind::Stream] {
            assert_ne!(mute_icon_name(kind, false), mute_icon_name(kind, true));
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let d_loc = match loc {
                    UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                    UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
                };
                for muted in [false, true] {
                    assert_eq!(
                        niridesk_design::validate_single_language_copy(
                            d_loc,
                            mute_action_label(kind, muted, loc)
                        ),
                        Ok(())
                    );
                }
            }
        }
        assert_ne!(
            mute_icon_name(MuteKind::Microphone, true),
            mute_icon_name(MuteKind::Output, true)
        );
    }
}
