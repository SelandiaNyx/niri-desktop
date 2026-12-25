//! Workspace assembly and PipeWire snapshot subscription wiring for Domain 4 (`AudioCapture`).
//!
//! - **Owns**: `subtab_labels`, `build_audio_capture_domain`, and `attach_audio_subscription`.
//! - **Does NOT own**: Individual card builders (delegated to `devices_profiles`, `mixer_guard`,
//!   `capture_record`, `screencast_control`, `media_privacy_ui`, `ocr_colors`), shared coordinator
//!   internals (`shared_state.rs`), or compact row-grammar widgets (`row_helpers.rs`).
//! - **Lifecycle & cycle-break boundary**: Registers all 9 cards via `coord.register_card_in_subtab`,
//!   clears all `AudioDomainShared` hooks and aborts the background `runtime.audio.subscribe()` task
//!   on `outer_scroller.connect_destroy`, and guards the UI `spawn_local` consumer with a weak
//!   `ScrolledWindow` reference so destroyed pages never retain or mutate stale widgets.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, pulse_library_version};

use super::shared_state::{AudioDomainShared, format_audio_context_badge};
use super::{
    capture_record, devices_profiles, media_privacy_ui, mixer_guard, ocr_colors, screencast_control,
};
use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Single-language `(id, label, icon_name)` metadata for the 4 Domain 4 sub-tabs.
pub(super) fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 4] {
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

/// Bridge `runtime.audio.subscribe()` updates to the GTK main loop with clean destroy teardown.
fn attach_audio_subscription(
    runtime: &StudioRuntime,
    outer_scroller: &gtk4::ScrolledWindow,
    shared: AudioDomainShared,
) {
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

    let scroller_weak = outer_scroller.downgrade();
    let sub_keep = Rc::clone(&sub_slot);
    glib::MainContext::default().spawn_local(async move {
        let _keep_sub_alive = sub_keep;
        while let Some(snap) = rx_ui.recv().await {
            if scroller_weak.upgrade().is_none() {
                break;
            }
            shared.apply_snapshot(&snap);
        }
    });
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
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| {
            s.volume_percent
        });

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
    let frame = build_domain_frame(&format_audio_context_badge(active_vol), &subtabs, coord);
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

    let profiles_card = devices_profiles::build_card_profiles_card(runtime, coord, &shared, loc);
    coord.register_card_in_subtab(
        "audio-card-profiles",
        &pane.switch_to,
        "devices",
        &devices_scroller,
        &profiles_card,
    );
    devices_page.append(&profiles_card);

    let echo_cancel_card = devices_profiles::build_echo_cancel_card(runtime, coord, &shared, loc);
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
        let hb_weak = hero_badge.downgrade();
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            if let Some(sink) = snap.active_sink()
                && let Some(hb) = hb_weak.upgrade()
            {
                hb.set_text(&format_audio_context_badge(sink.volume_percent));
            }
        }));
    }

    shared.apply_snapshot(&initial.audio_snapshot);

    {
        let shared_destroy = shared.clone();
        outer_scroller.connect_destroy(move |_| {
            shared_destroy.clear_hooks();
        });
    }

    if !runtime.read_only_mode {
        attach_audio_subscription(runtime, &outer_scroller, shared);
    }

    outer_scroller
}
