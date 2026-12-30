//! Pure numeric helpers and scene controls. The window editor batches
//! updates across cards. Never connect to a renderer from the UI.

use std::rc::Rc;
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use super::super::helpers::format_scene_layer_badge;
use crate::domains::wallpapers::{Change, WallpaperDomainShared};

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

pub(super) fn build_scene_persister(
    shared: &WallpaperDomainShared,
    scene_layer_badge: &gtk4::Label,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let sh = shared.clone();
    let layer_badge_weak = scene_layer_badge.downgrade();
    Rc::new(move || {
        if let Some(layer_badge) = layer_badge_weak.upgrade() {
            let (is_bottom, mouse) = {
                let g = sh.wp_state.borrow();
                (g.engine.sanitized_layer() == "bottom", g.engine.mouse)
            };
            layer_badge.set_text(format_scene_layer_badge(is_bottom, mouse, loc));
            if is_bottom && mouse {
                layer_badge.add_css_class("nd-badge-accent");
            } else {
                layer_badge.remove_css_class("nd-badge-accent");
            }
        }

        sh.changed(Change::Live);
    })
}

pub(super) fn build_audio_persister(shared: &WallpaperDomainShared) -> Rc<dyn Fn()> {
    let sh = shared.clone();
    Rc::new(move || sh.changed(Change::Live))
}
