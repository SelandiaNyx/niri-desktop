//! Wiring facade for `"wallpapers-gallery"` import, folder actions, deduplication, and filters.
//!
//! - **Owns**: orchestrating `filter_controls`, `import_local`, and `folder_and_dedupe` via
//!   [`wire_import_and_filters`], keeping the exact `pub(super)` contract expected by
//!   `gallery/card_shell.rs`.
//! - **Submodules**:
//!   - `copy_and_sanitize`: pure Bidi/control text sanitization and single-language formatters.
//!   - `filter_controls`: age-rating toggles, clear filters, pagination, dropdown, favorites, search.
//!   - `import_local`: `gtk4::FileDialog` import flow, SHA-256 copy, IPC apply, and gallery sync.
//!   - `folder_and_dedupe`: open folder, rescan, and trashed duplicate cleanup with confirmation.
//!   - `tests`: unit tests for sanitization and single-language copy purity.
//! - **Does NOT own**: widget construction (`card_shell.rs`), inspector/grid rendering
//!   (`grid_inspector.rs`), or wallpaper filesystem/IPC backends (`niridesk-sys`, `niridesk-ipc`).
//! - **Safety & lifecycle**: zero `unsafe`, zero panicking fallible production paths, `glib::WeakRef`
//!   handles in GTK signal and async callbacks to eliminate reference cycles, raw `PathBuf` values
//!   passed untouched to backend operations, and blocking I/O offloaded to `spawn_blocking`.

mod copy_and_sanitize;
mod filter_controls;
mod folder_and_dedupe;
mod import_local;

#[cfg(test)]
mod tests;

use niridesk_ipc::UiLocale;

use super::super::WallpaperDomainShared;
use super::card_shell::GalleryUi;
use super::grid_inspector::GridHandles;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Attach filter, local wallpaper import, open-folder, rescan, and deduplication handlers
/// to the pre-built widgets inside `ui`.
pub(super) fn wire_import_and_filters(
    ui: &GalleryUi,
    grid: &GridHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) {
    filter_controls::wire_filter_controls(ui, grid, runtime, shared, loc);
    import_local::wire_import_local(ui, grid, runtime, coord, shared, loc);
    folder_and_dedupe::wire_folder_and_dedupe(ui, grid, runtime, coord, shared, loc);
}
