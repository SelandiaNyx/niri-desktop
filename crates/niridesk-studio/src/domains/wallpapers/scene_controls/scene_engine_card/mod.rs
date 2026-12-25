//! Card `"wallpapers-scene"` — Render layer, target FPS, playback speed, wallpaper audio
//! volume/mute (bidirectionally synced with Sub-tab 3), interactive toggles, and wiring for
//! `scene_props_panel`.
//!
//! - **Submodule layout**:
//!   - `mod.rs` — Thin card facade creating the section header, badge, reset action, and wiring
//!     child builders together.
//!   - `persistence.rs` — Finite clamping/sanitization helpers, layer badge updater, and debounced
//!     async IPC persisters for scene engine state and wallpaper audio state.
//!   - `controls.rs` — GTK widget builders for segmented controls, playback/audio sliders,
//!     interactive switches, and the dynamic `project.json` properties container.
//!   - `wiring.rs` — Signal handlers, bidirectional audio sync, gallery selection listener, and
//!     "Reset Scene Props" confirmation dialog wiring.
//!   - `tests.rs` — Pure unit tests for finite clamping, snapping, and layer mapping helpers.
//! - **Explicitly does NOT touch**: Dynamic `project.json` widget generation
//!   (`scene_props_panel.rs`), global fit adaptation (`display_fit_card.rs`), or card registration
//!   (`domains/wallpapers/mod.rs` via `register_card_in_subtab`).

mod controls;
mod persistence;
mod wiring;

#[cfg(test)]
mod tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::helpers::{format_scene_layer_badge, scene_preview_fallback_notice};
use crate::domains::wallpapers::WallpaperDomainShared;
use crate::domains::{DomainCoordinator, build_section_card, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::wallpapers) fn build_scene_engine_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (scene_card, scene_actions, scene_body) = build_section_card(
        tr(
            loc,
            "动态场景引擎、播放速率与交互属性",
            "Dynamic Scene Engine, Speed & Interactive Properties",
        ),
        Some(tr(
            loc,
            "调节视频与场景播放速率、音频音量、渲染层级与目标帧率，并自定义选中动态场景的交互属性。",
            "Adjust playback speed, wallpaper audio, rendering layer, FPS, and per-scene project.json interactive properties.",
        )),
    );

    let init_eng = initial.wallpaper_state.engine.clone();
    let init_layer_is_bottom = init_eng.sanitized_layer() == "bottom";
    let scene_layer_badge = gtk4::Label::new(Some(format_scene_layer_badge(
        init_layer_is_bottom,
        init_eng.mouse,
        loc,
    )));
    scene_layer_badge.add_css_class("nd-badge");
    if init_layer_is_bottom && init_eng.mouse {
        scene_layer_badge.add_css_class("nd-badge-accent");
    }
    scene_actions.append(&scene_layer_badge);

    let reset_scene_props_btn =
        gtk4::Button::with_label(tr(loc, "重置场景属性", "Reset Scene Props"));
    reset_scene_props_btn.add_css_class("nd-action-danger");
    reset_scene_props_btn.set_visible(false);
    set_pointer(&reset_scene_props_btn);
    scene_actions.append(&reset_scene_props_btn);

    let preview_notice = gtk4::Label::new(Some(scene_preview_fallback_notice(loc)));
    preview_notice.add_css_class("nd-badge");
    preview_notice.set_halign(gtk4::Align::Start);
    preview_notice.set_wrap(true);
    preview_notice.set_xalign(0.0);
    scene_body.append(&preview_notice);

    let persist_scene_and_sync =
        persistence::build_scene_persister(runtime, shared, &scene_card, &scene_layer_badge, loc);
    let persist_audio_debounced =
        persistence::build_audio_persister(runtime, shared, &scene_card);

    let handles = controls::build_scene_engine_controls(
        &scene_body,
        initial,
        shared,
        &persist_scene_and_sync,
        loc,
    );

    wiring::wire_scene_engine_controls(
        runtime,
        coord,
        shared,
        handles,
        reset_scene_props_btn,
        persist_scene_and_sync,
        persist_audio_debounced,
        loc,
    );

    scene_card
}
