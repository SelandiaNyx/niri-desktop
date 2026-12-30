//! Domain 2 — Modular 4-Sub-Tab Wallpapers, Dynamic Scene & Multi-Display Workspace
//! (`StudioTab::Wallpapers`):
//!
//! Assembles Domain 2 as a 4-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//! editorial hero banner while keeping `build_wallpapers_domain` signature 100% compatible with
//! `window.rs` and routing every card through `coord.register_card_in_subtab` for `Ctrl+K` jumps:
//! 1. Sub-tab `"gallery"` (`壁纸画廊` / `Wallpaper Gallery`, `gallery/`):
//!    - `"wallpapers-gallery"`: Local `~/Pictures/Wallpapers` + Steam Workshop `431960` catalog.
//! 2. Sub-tab `"scene-controls"` (`画面与交互参数` / `Display & Scene`, `scene_controls/`):
//!    - `"wallpapers-display-fit"` & `"wallpapers-scene"`.
//! 3. Sub-tab `"playlist"` (`播放列表与定时` / `Playlist & Schedule`, `playlist_schedule/`):
//!    - `"wallpapers-playlist"`.
//! 4. Sub-tab `"outputs-policies"` (`多屏分配与智能策略` / `Displays & Policies`, `output_policies/`):
//!    - `"wallpapers-output-assign"` & `"wallpapers-smart-policies"`.
//!
//! Shared state and UI/thumbnail helpers live in `shared.rs` and `helpers.rs`.
//! - **Does NOT own**: `domains/mod.rs`, `window.rs`, `search_jump.rs`, `niridesk-shell`, or
//!   `niridesk-sys` internals.

mod gallery;
mod helpers;
mod output_policies;
mod playlist_schedule;
mod scene_controls;
mod selection;
mod shared;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

use helpers::{
    build_fit_slider_card, build_toggle_subcard, fit_mode_label, fit_mode_tooltip,
    format_wallpaper_backend_badge, load_thumbnail_async, resolve_primary_output_info,
    set_flow_children_unfocusable, sync_audio_mute_visual,
};
#[cfg(test)]
use shared::BoundedLruCache;
use shared::{ThumbCache, WallpaperDomainShared};

fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 4] {
    [
        (
            "gallery",
            tr(loc, "壁纸画廊", "Wallpaper Gallery"),
            "view-grid-symbolic",
        ),
        (
            "scene-controls",
            tr(loc, "画面与交互参数", "Display & Scene"),
            "preferences-desktop-display-symbolic",
        ),
        (
            "playlist",
            tr(loc, "播放列表与定时", "Playlist & Schedule"),
            "media-playlist-repeat-symbolic",
        ),
        (
            "outputs-policies",
            tr(loc, "多屏分配与智能策略", "Displays & Policies"),
            "video-display-symbolic",
        ),
    ]
}

/// Construct Domain 2 (`Wallpapers`) as a 4-sub-tab workspace wrapped in the outer viewport.
pub fn build_wallpapers_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let total_count = initial.wallpaper_library.items.len();
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("壁纸库 {total_count} 项"),
        UiLocale::EnUs => format!("{total_count} Items"),
    };

    let (gal_scroller, gal_page) = create_subtab_scroller();
    let (scene_scroller, scene_page) = create_subtab_scroller();
    let (pl_scroller, pl_page) = create_subtab_scroller();
    let (out_scroller, out_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            gal_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            scene_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            pl_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            out_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(&hero_badge_txt, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;

    let shared = WallpaperDomainShared::new(initial, hero_badge, Rc::clone(&pane.switch_to));

    // Sub-tab 1 ("gallery"): Wallpaper gallery, filter bar, inspector, SHA-256 import/dedup
    let gal_card = gallery::build_gallery_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-gallery",
        &pane.switch_to,
        "gallery",
        &gal_scroller,
        &gal_card,
    );
    gal_page.append(&gal_card);

    // Sub-tab 2 ("scene-controls"): Display fit/alignment/zoom + Scene engine & project.json props
    let fit_card = scene_controls::build_display_fit_card(runtime, initial, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-display-fit",
        &pane.switch_to,
        "scene-controls",
        &scene_scroller,
        &fit_card,
    );
    scene_page.append(&fit_card);

    let scene_card = scene_controls::build_scene_engine_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-scene",
        &pane.switch_to,
        "scene-controls",
        &scene_scroller,
        &scene_card,
    );
    scene_page.append(&scene_card);

    // Sub-tab 3 ("playlist"): Curated playlist queue, reorder/clear, timer/EOF/shuffle, synced audio
    let playlist_card =
        playlist_schedule::build_playlist_schedule_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-playlist",
        &pane.switch_to,
        "playlist",
        &pl_scroller,
        &playlist_card,
    );
    pl_page.append(&playlist_card);

    // Sub-tab 4 ("outputs-policies"): Per-output Niri display assignment + Smart pause/mute policies
    let outputs_card =
        output_policies::build_output_assignment_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-output-assign",
        &pane.switch_to,
        "outputs-policies",
        &out_scroller,
        &outputs_card,
    );
    out_page.append(&outputs_card);

    let policies_card =
        output_policies::build_smart_policies_card(runtime, initial, coord, &shared, loc);
    coord.register_card_in_subtab(
        "wallpapers-smart-policies",
        &pane.switch_to,
        "outputs-policies",
        &out_scroller,
        &policies_card,
    );
    out_page.append(&policies_card);

    // Initial cross-tab population (safe no-op if a listener has nothing pending).
    shared.notify_selection_changed();

    outer_scroller
}
