//! Pure numeric clamping / layer helpers and debounced async IPC persisters for the
//! `"wallpapers-scene"` card.
//!
//! - **What this file owns**: Finite-safe clamping for playback speed and audio volume,
//!   layer string mapping, layer badge status updates, and generation-guarded debounced
//!   persistence of scene-engine and audio state to `wallpaper_ctrl` + daemon IPC reload.
//! - **Safety & degradation boundaries**: Respects `runtime.read_only_mode` (never mutates
//!   persisted state in read-only mode), holds only `WeakRef`s to `owner_card` and
//!   `scene_layer_badge` so persister/timer closures never extend widget lifetimes, cancels
//!   tracked `glib::SourceId` slots on reschedule and `owner_card` destroy (clearing each slot
//!   before running its body to prevent double-remove), and uses monotonic `Cell<u64>` sequence
//!   tokens to coalesce rapid slider updates without stale writes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};

use super::super::display_fit_card::{clear_timer_slot, take_slot};
use super::super::helpers::format_scene_layer_badge;
use crate::domains::wallpapers::WallpaperDomainShared;
use crate::runtime::StudioRuntime;

pub(super) const SPEED_MIN: f64 = 0.25;
pub(super) const SPEED_MAX: f64 = 2.0;
pub(super) const SPEED_DEFAULT: f64 = 1.0;

/// Clamps playback speed into `[0.25, 2.0]`, falling back to `1.0` for non-finite values.
pub(super) fn clamp_playback_speed(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(SPEED_MIN, SPEED_MAX)
    } else {
        SPEED_DEFAULT
    }
}

/// Snaps a playback speed value to `0.05×` increments after finite-safe clamping.
pub(super) fn snap_playback_speed(raw: f64) -> f64 {
    (clamp_playback_speed(raw) * 20.0).round() / 20.0
}

/// Rounds and clamps wallpaper audio volume into `0..=100`, falling back to `0` for non-finite
/// inputs.
pub(super) fn clamp_audio_volume(raw: f64) -> u8 {
    if raw.is_finite() {
        raw.round().clamp(0.0, 100.0) as u8
    } else {
        0
    }
}

/// Maps the segmented control boolean into the persisted layer identifier.
pub(super) fn layer_name_from_bottom(is_bottom: bool) -> &'static str {
    if is_bottom { "bottom" } else { "background" }
}

/// Builds the debounced scene-engine & `scene_properties` persister + IPC reload trigger.
pub(super) fn build_scene_persister(
    runtime: &StudioRuntime,
    shared: &WallpaperDomainShared,
    owner_card: &gtk4::Box,
    scene_layer_badge: &gtk4::Label,
    loc: UiLocale,
) -> Rc<dyn Fn(u64)> {
    let scene_sync_seq = Rc::new(Cell::new(0_u64));
    let scene_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let timer_destroy = Rc::clone(&scene_timer);
        owner_card.connect_destroy(move |_| {
            clear_timer_slot(&timer_destroy);
        });
    }
    let rt = runtime.clone();
    let st_ref = Rc::clone(&shared.wp_state);
    let seq_ref = Rc::clone(&scene_sync_seq);
    let timer_ref = Rc::clone(&scene_timer);
    // Keep only WeakRefs so closures cannot prolong card or badge widget lifetimes.
    let card_weak = owner_card.downgrade();
    let layer_badge_weak = scene_layer_badge.downgrade();

    Rc::new(move |debounce_ms: u64| {
        if let Some(layer_badge) = layer_badge_weak.upgrade() {
            let (is_bottom, mouse) = {
                let g = st_ref.borrow();
                (g.engine.sanitized_layer() == "bottom", g.engine.mouse)
            };
            layer_badge.set_text(format_scene_layer_badge(is_bottom, mouse, loc));
            if is_bottom && mouse {
                layer_badge.add_css_class("nd-badge-accent");
            } else {
                layer_badge.remove_css_class("nd-badge-accent");
            }
        }
        clear_timer_slot(&timer_ref);
        if rt.read_only_mode {
            return;
        }
        let seq = seq_ref.get().wrapping_add(1);
        seq_ref.set(seq);
        let dispatch = {
            let rt_c = rt.clone();
            let st_c = Rc::clone(&st_ref);
            move || {
                let (eng, sc_props) = {
                    let g = st_c.borrow();
                    (g.engine.clone(), g.extra.get("scene_properties").cloned())
                };
                let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                let sock = rt_c.socket_path.clone();
                rt_c.tokio_rt.spawn(async move {
                    {
                        let mut guard = ctrl.lock().await;
                        let target_eng = &mut guard.state_mut().engine;
                        target_eng.layer = eng.layer;
                        target_eng.fps = eng.fps;
                        target_eng.speed = eng.speed;
                        target_eng.mouse = eng.mouse;
                        target_eng.parallax = eng.parallax;
                        target_eng.particles = eng.particles;
                        if let Some(sp) = sc_props {
                            guard
                                .state_mut()
                                .extra
                                .insert("scene_properties".to_string(), sp);
                        } else {
                            guard.state_mut().extra.remove("scene_properties");
                        }
                        if let Err(err) = guard.save_state() {
                            tracing::warn!(%err, "failed saving scene engine properties");
                        }
                    }
                    let _ = tokio::time::timeout(
                        Duration::from_millis(900),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                    )
                    .await;
                });
            }
        };
        if debounce_ms == 0 {
            dispatch();
        } else {
            let seq_check = Rc::clone(&seq_ref);
            let timer_done = Rc::clone(&timer_ref);
            let card_check = card_weak.clone();
            let src = glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                // Clear the slot BEFORE running dispatch so destroy/reschedule cannot
                // double-remove this already-firing one-shot SourceId.
                let _ = take_slot(&timer_done);
                if seq_check.get() == seq && card_check.upgrade().is_some() {
                    dispatch();
                }
            });
            if let Ok(mut pending) = timer_ref.try_borrow_mut() {
                *pending = Some(src);
            }
        }
    })
}

/// Builds the debounced wallpaper audio persister shared between Sub-tab 2 and Sub-tab 3.
pub(super) fn build_audio_persister(
    runtime: &StudioRuntime,
    shared: &WallpaperDomainShared,
    owner_card: &gtk4::Box,
) -> Rc<dyn Fn(u64)> {
    let audio_debounce_seq = Rc::new(Cell::new(0_u64));
    let audio_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let timer_destroy = Rc::clone(&audio_timer);
        owner_card.connect_destroy(move |_| {
            clear_timer_slot(&timer_destroy);
        });
    }
    let rt = runtime.clone();
    let st_ref = Rc::clone(&shared.wp_state);
    let seq_ref = Rc::clone(&audio_debounce_seq);
    let timer_ref = Rc::clone(&audio_timer);
    let card_weak = owner_card.downgrade();

    Rc::new(move |delay_ms: u64| {
        clear_timer_slot(&timer_ref);
        if rt.read_only_mode {
            return;
        }
        let next_seq = seq_ref.get().wrapping_add(1);
        seq_ref.set(next_seq);
        let seq_check = Rc::clone(&seq_ref);
        let timer_done = Rc::clone(&timer_ref);
        let card_check = card_weak.clone();
        let rt_c = rt.clone();
        let st_c = Rc::clone(&st_ref);
        let src = glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
            // Clear the slot BEFORE running persistence so destroy/reschedule cannot
            // double-remove this already-firing one-shot SourceId.
            let _ = take_slot(&timer_done);
            if seq_check.get() != next_seq
                || rt_c.read_only_mode
                || card_check.upgrade().is_none()
            {
                return;
            }
            let audio_snap = st_c.borrow().audio.clone();
            let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
            let sock = rt_c.socket_path.clone();
            rt_c.tokio_rt.spawn(async move {
                {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().audio = audio_snap;
                    if let Err(err) = guard.save_state() {
                        tracing::warn!(%err, "failed saving scene audio properties");
                    }
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        });
        if let Ok(mut pending) = timer_ref.try_borrow_mut() {
            *pending = Some(src);
        }
    })
}
