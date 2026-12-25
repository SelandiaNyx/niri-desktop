//! Async wallpaper library rescan trigger for `"wallpapers-gallery"`.
//!
//! - **Owns**: [`build_rescan_trigger`], running `scan_wallpaper_library` on
//!   `tokio::task::spawn_blocking` via `DomainCoordinator::spawn_scoped`, updating backend
//!   badges, replacing `library_items`, optionally re-selecting a key, and refreshing sibling
//!   sub-tabs.
//! - **Does NOT own**: gallery `FlowBox` rendering (`gallery_grid.rs`), duplicate cleanup or
//!   import copy (`actions_import/`), or filesystem scanning internals (`niridesk-sys`).
//! - **Safety & lifecycle**: zero `unsafe`, zero panicking production paths, never blocks the
//!   GTK main thread, and re-enables the rescan button on both success and failure paths.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperSource, scan_wallpaper_library};

use super::filter_sort::format_rescan_complete_message;
use super::super::super::{WallpaperDomainShared, format_wallpaper_backend_badge};
use super::super::card_shell::GalleryUi;
use crate::domains::{DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Build the shared safe async library rescan callback accepting an optional key to select
/// once scanning completes.
pub(super) fn build_rescan_trigger(
    ui: &GalleryUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    rebuild_gallery: Rc<dyn Fn()>,
    loc: UiLocale,
) -> Rc<dyn Fn(Option<String>)> {
    let rt = runtime.clone();
    let sh = shared.clone();
    let status_lbl_w = ui.insp_status.downgrade();
    let rescan_w = ui.rescan_btn.downgrade();
    let backend_badge_w = ui.backend_badge.downgrade();
    let coord_c = coord.clone();

    Rc::new(move |select_after: Option<String>| {
        let snap = sh.wp_state.borrow().clone();
        let sh_done = sh.clone();
        let reb_c = Rc::clone(&rebuild_gallery);
        let status_c_w = status_lbl_w.clone();
        let btn_done_w = rescan_w.clone();
        let badge_done_w = backend_badge_w.clone();
        let coord_done = coord_c.clone();
        if let Some(btn) = rescan_w.upgrade() {
            btn.set_sensitive(false);
        }
        if let Some(lbl) = status_lbl_w.upgrade() {
            lbl.set_text(tr(loc, "正在扫描壁纸目录…", "Scanning wallpaper library..."));
        }
        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || scan_wallpaper_library(&snap, &[]))
                    .await
                    .ok()
            },
            move |res| {
                if let Some(btn) = btn_done_w.upgrade() {
                    btn.set_sensitive(true);
                }
                let Some(scanned) = res else {
                    let err_msg = tr(
                        loc,
                        "壁纸库扫描失败，请稍后重试。",
                        "Wallpaper library scan failed.",
                    );
                    if let Some(lbl) = status_c_w.upgrade() {
                        lbl.set_text(err_msg);
                    }
                    coord_done.toast(err_msg);
                    return;
                };
                let local_n = scanned
                    .items
                    .iter()
                    .filter(|i| i.source == WallpaperSource::Local)
                    .count();
                let total_n = scanned.items.len();
                let (b_kind, b_txt, b_tip) =
                    format_wallpaper_backend_badge(scanned.backends, loc);
                if let Some(badge_done) = badge_done_w.upgrade() {
                    set_badge_state(&badge_done, b_kind, b_txt);
                    badge_done.set_tooltip_text(Some(b_tip));
                }
                *sh_done.library_items.borrow_mut() = scanned.items;
                if let Some(k) = select_after {
                    *sh_done.selected_key.borrow_mut() = Some(k);
                }
                reb_c();
                sh_done.notify_playlist_changed();
                sh_done.trigger_outputs_refresh();
                let msg = format_rescan_complete_message(total_n, local_n, loc);
                if let Some(lbl) = status_c_w.upgrade() {
                    lbl.set_text(&msg);
                }
                coord_done.toast(&msg);
            },
        );
    })
}
