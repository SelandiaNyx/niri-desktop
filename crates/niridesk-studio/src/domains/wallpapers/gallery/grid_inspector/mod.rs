//! Wiring facade for `"wallpapers-gallery"` inspector pane, paginated `FlowBox` grid,
//! cross-subtab refresh hook, and async library rescan trigger.
//!
//! - **Owns**: [`GridHandles`] and [`wire_grid_and_inspector`], keeping the exact `pub(super)`
//!   contract expected by `gallery/card_shell.rs`, `actions_apply.rs`, and `actions_import/`.
//! - **Submodules**:
//!   - `filter_sort`: pure filter/sort/selection-fallback logic and single-language copy formatters.
//!   - `inspector`: inspector pane updater with monotonic thumbnail request sequence guard.
//!   - `gallery_grid`: paginated `FlowBox` rebuilder and cross-subtab refresh hook.
//!   - `rescan`: background `spawn_blocking` wallpaper library rescan trigger.
//!   - `tests`: offline unit tests for filtering, sorting, selection fallback, and copy purity.
//! - **Does NOT own**: widget construction (`card_shell.rs`), thumbnail LRU eviction
//!   (`shared.rs::thumb_cache`), Bidi import sanitization (`actions_import/copy_and_sanitize.rs`),
//!   or backend scan/filter internals (`niridesk-sys`).
//! - **Safety & lifecycle**: zero `unsafe`, zero panicking production paths, passes
//!   `sh.thumb_cache` straight through to `load_thumbnail_async`, and guards async paintable
//!   writes with monotonic sequence counters (`gallery_seq` / `insp_pic_seq`).

mod filter_sort;
mod gallery_grid;
mod inspector;
mod rescan;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use niridesk_ipc::UiLocale;

use super::super::WallpaperDomainShared;
use super::card_shell::GalleryUi;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct GridHandles {
    pub(super) update_inspector: Rc<dyn Fn()>,
    pub(super) rebuild_gallery: Rc<dyn Fn()>,
    pub(super) trigger_rescan: Rc<dyn Fn(Option<String>)>,
}

/// Wire the gallery inspector updater, paginated `FlowBox` grid rebuilder, cross-subtab
/// refresh hook, and async library rescan helper onto the pre-built widgets inside `ui`.
pub(super) fn wire_grid_and_inspector(
    ui: &GalleryUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> GridHandles {
    let update_inspector = inspector::build_inspector_updater(ui, runtime, shared, loc);
    let rebuild_gallery = gallery_grid::build_gallery_rebuilder(
        ui,
        runtime,
        shared,
        Rc::clone(&update_inspector),
        loc,
    );

    rebuild_gallery();
    gallery_grid::register_refresh_hook(ui, shared, Rc::clone(&rebuild_gallery), loc);

    let trigger_rescan =
        rescan::build_rescan_trigger(ui, runtime, coord, shared, Rc::clone(&rebuild_gallery), loc);

    GridHandles {
        update_inspector,
        rebuild_gallery,
        trigger_rescan,
    }
}
