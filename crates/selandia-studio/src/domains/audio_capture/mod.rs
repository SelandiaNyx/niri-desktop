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
//!      drop-in (`52-selandia-echo-cancel.conf`) + read-only `EasyEffects` detection.
//! 2. Sub-tab `"mixer"` (`混音与防爆音护盾` / `Mixer & Anti-Crackle`, `mixer_guard.rs`):
//!    - `"audio-input-quantum"`: PipeWire clock quantum (`Auto`, `256`, `512`, `1024`) + universal
//!      high-rate USB (`>= 96 kHz`) & Wine/game (`512/48000`) anti-crackle guard.
//!    - `"audio-mixer"`: Live per-application playback stream mixer & output sink routing.
//! 3. Sub-tab `"capture"` (`截图与硬件录屏` / `Capture & Recording`, `capture_record.rs`):
//!    - `"capture-center"`: Native `selandia-capture` screenshots + `gpu-screen-recorder` VA-API MP4.
//! 4. Sub-tab `"ocr-colors"` (`识字与取色历史` / `OCR & Color Swatches`, `ocr_colors.rs`):
//!    - `"capture-ocr-swatches"`: Offline `selandia-capture` / `tesseract` OCR & 24-color swatches.
//!
//! - **Does NOT own**: `domains/mod.rs`, `window.rs`, `search_jump.rs`, or `selandia-sys` backends.
//! - **Fault-isolation & lifecycle**: Each sub-tab owns an isolated `ScrolledWindow` registered via
//!   `coord.register_card_in_subtab`; a single `runtime.audio.subscribe()` stream feeds registered
//!   listeners and aborts cleanly on `outer_scroller.connect_destroy`.

mod capture_record;
mod devices_profiles;
mod mixer_guard;
mod ocr_colors;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{AudioSnapshot, pulse_library_version};

use crate::domains::{
    DomainCoordinator, SubtabSpec, build_domain_hero, build_subtab_workspace, set_pointer,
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

pub(super) fn create_subtab_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nyx-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page_box.set_hexpand(true);
    page_box.set_margin_top(4);
    page_box.set_margin_bottom(26);
    page_box.set_margin_end(6);

    scroller.set_child(Some(&page_box));
    (scroller, page_box)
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
        readout.add_css_class("nyx-badge-warn");
    } else {
        readout.remove_css_class("nyx-badge-warn");
    }
}

pub(super) fn clamp_volume_percent(raw: f64) -> u16 {
    if !raw.is_finite() {
        return 0;
    }
    raw.round().clamp(0.0, 150.0) as u16
}

pub(super) fn configure_flow_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

pub(super) fn set_switch_pointer(sw: &gtk4::Switch) {
    set_pointer(sw);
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

/// Construct Domain 4 (`AudioCapture`) as a 4-sub-tab workspace wrapped in the outer viewport.
pub fn build_audio_capture_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(16);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let pa_ver = pulse_library_version();
    let active_vol = initial
        .audio_snapshot
        .active_sink()
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| s.volume_percent);

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "音频架构、编码与屏幕捕获", "AUDIO, CODECS & CAPTURE"),
        tr(loc, "音频与录屏", "Audio & Capture"),
        tr(
            loc,
            "管理 PipeWire 声卡配置与蓝牙编码、WebRTC 降噪、防爆音缓冲、应用混音，以及硬件录屏与离线识字。",
            "Manage PipeWire card profiles, Bluetooth codecs, WebRTC echo-cancel, anti-crackle mixer, VA-API recording, and offline OCR.",
        ),
        &format!("PipeWire · libpulse {pa_ver} · {active_vol}%"),
    );
    outer_box.append(&hero);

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
    let pane = build_subtab_workspace(&subtabs);
    outer_box.append(&pane.container);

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

    let mixer_card = mixer_guard::build_stream_mixer_card(runtime, initial, &shared, loc);
    coord.register_card_in_subtab(
        "audio-mixer",
        &pane.switch_to,
        "mixer",
        &mixer_scroller,
        &mixer_card,
    );
    mixer_page.append(&mixer_card);

    // Sub-tab 3 ("capture"): Region/Window/Screen Screenshots + VA-API Screen Recorder
    let capture_card = capture_record::build_capture_record_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "capture-center",
        &pane.switch_to,
        "capture",
        &capture_scroller,
        &capture_card,
    );
    capture_page.append(&capture_card);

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

    // Update hero badge whenever an AudioSnapshot arrives
    {
        let hb = hero_badge;
        let pa_ver_c = pa_ver;
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            if let Some(sink) = snap.active_sink() {
                hb.set_text(&format!(
                    "PipeWire · libpulse {} · {}%",
                    pa_ver_c, sink.volume_percent
                ));
            }
        }));
    }

    shared.apply_snapshot(&initial.audio_snapshot);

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
}
