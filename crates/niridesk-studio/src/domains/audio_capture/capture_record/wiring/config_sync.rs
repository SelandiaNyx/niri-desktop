//! Off-thread saved recorder configuration loading and option-control signal bindings for
//! Domain 4 card `"capture-center"`.
//!
//! - **Owns**: Pure dropdown index mapping (`target`/`codec`) and [`wire_config_load_and_options`].
//! - **Does NOT own**: Widget construction (`ui_layout.rs`) or recording toggle execution.
//! - **Lifecycle safety**: Loads `screen-recorder.json` via `spawn_blocking` and downgrades every
//!   captured GTK handle — including [`crate::domains::SegmentedControl::downgrade`] — via
//!   `glib::WeakRef` so destroyed widgets are never retained by async callbacks.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_sys::{RecordCodec, RecordTarget, ScreenRecorderConfig};

use super::super::ui_layout::CaptureRecordWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Map a [`RecordTarget`] to its dropdown row index in `"capture-center"`.
pub(super) const fn target_to_index(target: &RecordTarget) -> u32 {
    match target {
        RecordTarget::FocusedWindow => 1,
        RecordTarget::Portal => 2,
        RecordTarget::Screen | RecordTarget::Output(_) => 0,
    }
}

/// Map a dropdown row index back to a [`RecordTarget`].
pub(super) const fn index_to_target(index: u32) -> RecordTarget {
    match index {
        1 => RecordTarget::FocusedWindow,
        2 => RecordTarget::Portal,
        _ => RecordTarget::Screen,
    }
}

/// Map a [`RecordCodec`] to its dropdown row index in `"capture-center"`.
pub(super) const fn codec_to_index(codec: RecordCodec) -> u32 {
    match codec {
        RecordCodec::Av1 => 1,
        RecordCodec::Hevc => 2,
        RecordCodec::H264 => 3,
        RecordCodec::Auto => 0,
    }
}

/// Map a dropdown row index back to a [`RecordCodec`].
pub(super) const fn index_to_codec(index: u32) -> RecordCodec {
    match index {
        1 => RecordCodec::Av1,
        2 => RecordCodec::Hevc,
        3 => RecordCodec::H264,
        _ => RecordCodec::Auto,
    }
}

/// Load saved recorder preferences off-thread and wire option widgets to mutate `w.rec_cfg`.
pub(super) fn wire_config_load_and_options(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
) {
    // Load saved recorder config off-thread with weak handles across all controls.
    {
        let cfg_load = Rc::clone(&w.rec_cfg);
        let target_dd_w = w.rec_target_dd.downgrade();
        let codec_dd_w = w.rec_codec_dd.downgrade();
        let desk_sw_w = w.rec_desk_sw.downgrade();
        let mic_sw_w = w.rec_mic_sw.downgrade();
        let fps_seg_w = w.fps_seg.downgrade();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(ScreenRecorderConfig::load_default)
                    .await
                    .ok()
            },
            move |loaded_opt| {
                let Some(loaded) = loaded_opt else {
                    return;
                };
                if let Some(dd) = target_dd_w.upgrade() {
                    dd.set_selected(target_to_index(&loaded.target));
                }
                if let Some(dd) = codec_dd_w.upgrade() {
                    dd.set_selected(codec_to_index(loaded.codec));
                }
                if let Some(sw) = desk_sw_w.upgrade() {
                    sw.set_active(loaded.include_desktop_audio);
                }
                if let Some(sw) = mic_sw_w.upgrade() {
                    sw.set_active(loaded.include_microphone);
                }
                fps_seg_w.set_active(loaded.fps);
                *cfg_load.borrow_mut() = loaded;
            },
        );
    }

    // Bind recorder option controls to update the shared in-memory config.
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_target_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().target = index_to_target(dd.selected());
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_codec_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().codec = index_to_codec(dd.selected());
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_desk_sw.connect_state_set(move |_, active| {
            cfg.borrow_mut().include_desktop_audio = active;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&w.rec_cfg);
        w.rec_mic_sw.connect_state_set(move |_, active| {
            cfg.borrow_mut().include_microphone = active;
            glib::Propagation::Proceed
        });
    }
}
