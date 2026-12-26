//! Signal wiring for Domain 4 Card 1 (`"audio-master"`): snapshot listener, 150% over-amp
//! toggle, debounced master/mic level sliders, mute toggles, and refresh button.
//!
//! - **Owns**: Connecting GTK signals and `AudioDomainShared` listeners to `StudioRuntime`.
//! - **Does NOT own**: Widget layout (`mod.rs`), row rendering (`device_rows.rs`), or clamping and
//!   display sanitization rules (`sanitize.rs`).
//! - **Lifecycle safety**: Every closure capturing sibling or self GTK widgets stores a
//!   `glib::WeakRef`, preventing strong reference cycles and post-destroy updates.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::AudioSnapshot;

use super::super::super::AudioDomainShared;
use super::sanitize::{
    MASTER_BASE_MAX_PERCENT, MIC_MAX_PERCENT, clamp_level_percent, master_max_percent,
};
use super::weak_handles::{WeakRoutingWidgets, sync_snapshot_widgets};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Subscribe the routing card to `AudioDomainShared` snapshots using only weak widget handles.
pub(super) fn wire_snapshot_listener(
    shared: &AudioDomainShared,
    weak: WeakRoutingWidgets,
    runtime: &StudioRuntime,
    loc: UiLocale,
) {
    let rt_c = runtime.clone();
    shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
        if let Some(widgets) = weak.upgrade() {
            sync_snapshot_widgets(&widgets, snap, &rt_c, loc);
        }
    }));
}

/// Wire the 150% Over-Amplification switch to update the master slider ceiling, persist state,
/// notify the Stream Mixer card, and inform the daemon via one-shot IPC.
pub(super) fn wire_overamp_switch(
    overamp_switch: &gtk4::Switch,
    vol_adj: &gtk4::Adjustment,
    shared: &AudioDomainShared,
    runtime: &StudioRuntime,
) {
    let rt = runtime.clone();
    let adj_weak = vol_adj.downgrade();
    let shared_c = shared.clone();
    overamp_switch.connect_state_set(move |_, enabled| {
        if rt.read_only_mode {
            return glib::Propagation::Stop;
        }
        rt.audio.set_overamp_enabled(enabled);
        let max_pct = master_max_percent(enabled);
        let max_v = f64::from(max_pct);
        if let Some(adj) = adj_weak.upgrade() {
            let cur = adj.value();
            if !cur.is_finite() || cur < 0.0 {
                adj.set_value(0.0);
            } else if cur > max_v {
                adj.set_value(max_v);
            }
            adj.set_upper(max_v);
        }
        shared_c.notify_overamp(enabled);
        let write_lock = std::sync::Arc::clone(&rt.theme_write_lock);
        let sock = rt.socket_path.clone();
        rt.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = niridesk_sys::AppearanceConfigFile::default_path();
            let mut app_cfg = niridesk_sys::AppearanceConfigFile::load_from(&app_path);
            app_cfg.audio_overamp = enabled;
            let _ = app_cfg.save_to(&app_path);
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                niridesk_ipc::IpcClient::send_oneshot(
                    &sock,
                    niridesk_ipc::DaemonRequest::SetAudioOveramp { enabled },
                ),
            )
            .await;
        });
        glib::Propagation::Proceed
    });
}

/// Wire master output volume slider (150ms debounce) and mute toggle button.
pub(super) fn wire_master_controls(
    mute_btn: &gtk4::Button,
    vol_scale: &gtk4::Scale,
    vol_readout: &gtk4::Label,
    overamp_switch: &gtk4::Switch,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    runtime: &StudioRuntime,
) {
    // Master Volume slider (150ms debounce)
    let vol_seq = Rc::new(Cell::new(0_u64));
    let vol_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&shared.suppress_feedback);
        let ro_weak = vol_readout.downgrade();
        let overamp_weak = overamp_switch.downgrade();
        let vol_seq = Rc::clone(&vol_seq);
        let vol_timer = Rc::clone(&vol_timer);
        vol_scale.connect_value_changed(move |sc| {
            let overamp_on = overamp_weak.upgrade().is_some_and(|sw| sw.is_active());
            let pct = clamp_level_percent(sc.value(), master_max_percent(overamp_on));
            if let Some(ro) = ro_weak.upgrade() {
                ro.set_text(&format!("{pct}%"));
                if pct > MASTER_BASE_MAX_PERCENT {
                    ro.add_css_class("nd-badge-warn");
                } else {
                    ro.remove_css_class("nd-badge-warn");
                }
            }
            if fb.get() || rt.read_only_mode {
                return;
            }
            let seq = vol_seq.get().wrapping_add(1);
            vol_seq.set(seq);
            if let Ok(mut t) = vol_timer.try_borrow_mut()
                && let Some(prev) = t.take()
            {
                prev.remove();
            }
            let seq_check = Rc::clone(&vol_seq);
            let timer_done = Rc::clone(&vol_timer);
            let rt_c = rt.clone();
            let src = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if let Ok(mut t) = timer_done.try_borrow_mut() {
                    *t = None;
                }
                if seq_check.get() == seq {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.set_sink_volume(None, pct).await;
                    });
                }
            });
            if let Ok(mut t) = vol_timer.try_borrow_mut() {
                *t = Some(src);
            } else {
                src.remove();
            }
        });
    }
    {
        let timer_unmap = Rc::clone(&vol_timer);
        let seq_unmap = Rc::clone(&vol_seq);
        vol_scale.connect_unmap(move |_| {
            seq_unmap.set(seq_unmap.get().wrapping_add(1));
            if let Ok(mut t) = timer_unmap.try_borrow_mut()
                && let Some(prev) = t.take()
            {
                prev.remove();
            }
        });
        vol_scale.connect_destroy(move |_| {
            vol_seq.set(vol_seq.get().wrapping_add(1));
            if let Ok(mut t) = vol_timer.try_borrow_mut()
                && let Some(prev) = t.take()
            {
                prev.remove();
            }
        });
    }

    // Master Mute toggle
    {
        let rt = runtime.clone();
        let shared_c = shared.clone();
        let coord_c = coord.clone();
        mute_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _ = audio_c.toggle_default_mute().await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                },
            );
        });
    }
}

/// Wire microphone input gain slider (150ms debounce) and mute toggle button.
pub(super) fn wire_mic_controls(
    mic_mute_btn: &gtk4::Button,
    mic_scale: &gtk4::Scale,
    mic_readout: &gtk4::Label,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    runtime: &StudioRuntime,
) {
    // Mic Volume slider (150ms debounce)
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&shared.suppress_feedback);
        let ro_weak = mic_readout.downgrade();
        let mic_seq = Rc::new(Cell::new(0_u64));
        let mic_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let mic_seq_cb = Rc::clone(&mic_seq);
        let mic_timer_cb = Rc::clone(&mic_timer);
        mic_scale.connect_value_changed(move |sc| {
            let pct = clamp_level_percent(sc.value(), MIC_MAX_PERCENT);
            if let Some(ro) = ro_weak.upgrade() {
                ro.set_text(&format!("{pct}%"));
            }
            if fb.get() || rt.read_only_mode {
                return;
            }
            let seq = mic_seq_cb.get().wrapping_add(1);
            mic_seq_cb.set(seq);
            if let Ok(mut t) = mic_timer_cb.try_borrow_mut()
                && let Some(prev) = t.take()
            {
                prev.remove();
            }
            let seq_check = Rc::clone(&mic_seq_cb);
            let timer_done = Rc::clone(&mic_timer_cb);
            let rt_c = rt.clone();
            let src = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if let Ok(mut t) = timer_done.try_borrow_mut() {
                    *t = None;
                }
                if seq_check.get() == seq {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.set_source_volume(None, pct).await;
                    });
                }
            });
            if let Ok(mut t) = mic_timer_cb.try_borrow_mut() {
                *t = Some(src);
            } else {
                src.remove();
            }
        });
        let timer_unmap = Rc::clone(&mic_timer);
        let seq_unmap = Rc::clone(&mic_seq);
        mic_scale.connect_unmap(move |_| {
            seq_unmap.set(seq_unmap.get().wrapping_add(1));
            if let Ok(mut t) = timer_unmap.try_borrow_mut()
                && let Some(prev) = t.take()
            {
                prev.remove();
            }
        });
        mic_scale.connect_destroy(move |_| {
            mic_seq.set(mic_seq.get().wrapping_add(1));
            if let Ok(mut t) = mic_timer.try_borrow_mut()
                && let Some(prev) = t.take()
            {
                prev.remove();
            }
        });
    }

    // Mic Mute toggle
    {
        let rt = runtime.clone();
        let shared_c = shared.clone();
        let coord_c = coord.clone();
        mic_mute_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _ = audio_c.toggle_default_mic_mute().await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                },
            );
        });
    }
}

/// Wire the Refresh Devices button without holding a strong self-reference in the async callback.
pub(super) fn wire_refresh_button(
    refresh_btn: &gtk4::Button,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    runtime: &StudioRuntime,
) {
    let rt = runtime.clone();
    let shared_c = shared.clone();
    let coord_c = coord.clone();
    refresh_btn.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        let btn_weak = btn.downgrade();
        let audio_c = rt.audio.clone();
        let sh = shared_c.clone();
        coord_c.spawn_scoped(
            &rt,
            async move { audio_c.refresh_snapshot().await.ok() },
            move |snap_opt| {
                if let Some(btn_done) = btn_weak.upgrade() {
                    btn_done.set_sensitive(true);
                }
                if let Some(ref s) = snap_opt {
                    sh.apply_snapshot(s);
                }
                sh.trigger_cards_refresh();
            },
        );
    });
}
