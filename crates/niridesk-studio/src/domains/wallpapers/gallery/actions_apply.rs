//! Per-wallpaper alignment override, favorite toggle, playlist toggle, `Apply Wallpaper`,
//! and `Next Wallpaper` cycle wiring for `"wallpapers-gallery"`.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::{WallpaperFitMode, WallpaperKind};

use super::super::{WallpaperDomainShared, selection};
use super::card_shell::GalleryUi;
use super::grid_inspector::GridHandles;
use super::tile_widget::{FilterChip, sync_favorite_button, sync_playlist_button};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_apply_and_cycle(
    ui: &GalleryUi,
    grid: &GridHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) {
    let active_chip = ui.active_chip.clone();
    let favorites_only_filter = ui.favorites_only_filter.clone();
    let cycle_btn = ui.cycle_btn.clone();
    let item_fit_dd = ui.item_fit_dd.clone();
    let suppress_fit_dd = ui.suppress_fit_dd.clone();
    let fav_btn = ui.fav_btn.clone();
    let fav_icon = ui.fav_icon.clone();
    let playlist_btn = ui.playlist_btn.clone();
    let playlist_icon = ui.playlist_icon.clone();
    let apply_wp_btn = ui.apply_wp_btn.clone();
    let insp_status = ui.insp_status.clone();
    let filtered_keys = ui.filtered_keys.clone();
    let tile_widgets = ui.tile_widgets.clone();
    let rebuild_gallery = Rc::clone(&grid.rebuild_gallery);
    let update_inspector = Rc::clone(&grid.update_inspector);
    // Wire Per-Wallpaper Alignment Override DropDown in Inspector
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let upd = Rc::clone(&update_inspector);
        let sup_fit = Rc::clone(&suppress_fit_dd);
        let modes: [Option<WallpaperFitMode>; 6] = [
            None,
            Some(WallpaperFitMode::Auto),
            Some(WallpaperFitMode::Contain),
            Some(WallpaperFitMode::Cover),
            Some(WallpaperFitMode::Stretch),
            Some(WallpaperFitMode::Center),
        ];
        item_fit_dd.connect_selected_notify(move |dd| {
            if sup_fit.get() {
                return;
            }
            let target_opt = modes.get(dd.selected() as usize).copied().flatten();
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let props_snap = {
                let mut g = sh.wp_state.borrow_mut();
                g.set_per_wallpaper_alignment(&key, target_opt);
                g.extra.get("wallpaper_properties").cloned()
            };
            upd();
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            rt.tokio_rt.spawn(async move {
                {
                    let mut guard = ctrl.lock().await;
                    if let Some(props) = props_snap {
                        guard
                            .state_mut()
                            .extra
                            .insert("wallpaper_properties".to_string(), props);
                    }
                    let _ = guard.save_state();
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        });
    }

    // Wire Favorite Toggle
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let tw_ref = Rc::clone(&tile_widgets);
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let reb = Rc::clone(&rebuild_gallery);
        let fav_icon_c = fav_icon;

        fav_btn.connect_clicked(move |btn| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let now_fav = sh.wp_state.borrow_mut().toggle_favorite(&key);
            if let Some(it) = sh
                .library_items
                .borrow_mut()
                .iter_mut()
                .find(|i| i.canonical_key == key)
            {
                it.favorite = now_fav;
            }
            if !rt.read_only_mode {
                let favs = sh.wp_state.borrow().favorites.clone();
                let ctrl = Arc::clone(&rt.wallpaper_ctrl);
                rt.tokio_rt.spawn(async move {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().favorites = favs;
                    let _ = guard.save_state();
                });
            }
            sync_favorite_button(btn, &fav_icon_c, now_fav, loc);
            if fav_only_ref.get() && !now_fav {
                reb();
            } else if let Some((_, star_img, _)) = tw_ref.borrow().get(&key) {
                star_img.set_visible(now_fav);
            }
        });
    }

    // Wire Playlist Membership Toggle
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let chip_ref = Rc::clone(&active_chip);
        let reb = Rc::clone(&rebuild_gallery);
        let pl_icon_c = playlist_icon;

        playlist_btn.connect_clicked(move |btn| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let kind = sh
                .library_items
                .borrow()
                .iter()
                .find(|i| i.canonical_key == key)
                .map_or(WallpaperKind::Image, |i| i.kind);
            let mode = if kind == WallpaperKind::Image {
                "preview"
            } else {
                "live"
            };
            let (now_in, items_snap) = {
                let mut g = sh.wp_state.borrow_mut();
                let in_list = g.toggle_playlist_item(&key, mode);
                (in_list, g.playlist.items.clone())
            };
            sync_playlist_button(btn, &pl_icon_c, now_in, loc);
            if !rt.read_only_mode {
                let ctrl = Arc::clone(&rt.wallpaper_ctrl);
                let sock = rt.socket_path.clone();
                rt.tokio_rt.spawn(async move {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().playlist.items = items_snap;
                    let _ = guard.save_state();
                    drop(guard);
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        niridesk_ipc::IpcClient::send_oneshot(
                            &sock,
                            niridesk_ipc::DaemonRequest::WallpaperReloadDisplay,
                        ),
                    )
                    .await;
                });
            }
            sh.notify_playlist_changed();
            if chip_ref.get() == FilterChip::PlaylistOnly && !now_in {
                reb();
            }
        });
    }

    // Wire Apply Wallpaper button
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let fk_ref = Rc::clone(&filtered_keys);
        let status_lbl = insp_status.clone();
        let coord_c = coord.clone();

        apply_wp_btn.connect_clicked(move |btn| {
            let item_opt = {
                let items = sh.library_items.borrow();
                let visible = fk_ref.borrow();
                let sel = sh.selected_key.borrow().clone();
                sel.as_deref()
                    .and_then(|k| {
                        items.iter().find(|i| {
                            (i.canonical_key == k || i.media_path.to_string_lossy() == k)
                                && visible.iter().any(|vk| vk == &i.canonical_key)
                        })
                    })
                    .cloned()
            };
            let Some(item) = item_opt else {
                return;
            };
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已验证壁纸参数。",
                    "Preview mode: parameters verified.",
                );
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }

            selection::choose(
                &rt,
                &coord_c,
                &sh,
                btn,
                Some(&status_lbl),
                DaemonRequest::WallpaperSet {
                    path: item.canonical_key,
                },
                loc,
            );
        });
    }

    // Wire Next Wallpaper (Cycle)
    {
        let rt = runtime.clone();
        let status_lbl = insp_status;
        let sh = shared.clone();
        let coord_c = coord.clone();
        cycle_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已跳过壁纸切换。",
                    "Preview mode: skipped cycling wallpaper.",
                );
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            selection::choose(
                &rt,
                &coord_c,
                &sh,
                btn,
                Some(&status_lbl),
                DaemonRequest::WallpaperCycle,
                loc,
            );
        });
    }
}
