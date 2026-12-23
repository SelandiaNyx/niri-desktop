//! Per-wallpaper alignment override, favorite toggle, playlist toggle, `Apply Wallpaper`,
//! and `Next Wallpaper` cycle wiring for `"wallpapers-gallery"`.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{WallpaperFitMode, WallpaperKind};

use super::super::WallpaperDomainShared;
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
    let apply_busy = ui.apply_busy.clone();
    let lwe_installed = ui.lwe_installed;
    let backends = shared.backends;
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
        let apply_busy_ref = Rc::clone(&apply_busy);
        let status_lbl = insp_status.clone();
        let coord_c = coord.clone();
        let tw_apply = Rc::clone(&tile_widgets);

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

            apply_busy_ref.set(true);
            btn.set_sensitive(false);
            let ipc_path = item.canonical_key.clone();
            let applied_key_done = item.canonical_key.clone();
            let kind = item.kind;
            let sock = rt.socket_path.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let status_done = status_lbl.clone();
            let btn_done = btn.clone();
            let busy_done = Rc::clone(&apply_busy_ref);
            let coord_done = coord_c.clone();
            let sh_done = sh.clone();
            let tw_done = Rc::clone(&tw_apply);
            let preview_fallback = item
                .effective_preview_image()
                .map(|p| p.display().to_string());

            rt.spawn_on_main(
                async move {
                    let resp = tokio::time::timeout(
                        Duration::from_millis(1200),
                        IpcClient::send_oneshot(
                            &sock,
                            DaemonRequest::WallpaperSet {
                                path: ipc_path.clone(),
                            },
                        ),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok);
                    let sel_entry = niridesk_sys::WallpaperSelectionEntry {
                        path: ipc_path.clone(),
                        mode: if kind == WallpaperKind::Image {
                            "preview".to_string()
                        } else {
                            "live".to_string()
                        },
                        fallback: preview_fallback,
                    };
                    if resp.is_none() {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().selection = Some(sel_entry.clone());
                        if let Err(err) = guard.save_state() {
                            tracing::warn!(%err, "failed saving fallback wallpaper selection");
                        }
                    }
                    (resp, sel_entry)
                },
                move |(resp, sel_entry)| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    let is_err = matches!(resp, Some(DaemonResponse::Error { .. }));
                    if !is_err {
                        *sh_done.active_applied_key.borrow_mut() = Some(applied_key_done.clone());
                        sh_done.wp_state.borrow_mut().selection = Some(sel_entry);
                        for (k, (tile_b, _, badge_lbl)) in tw_done.borrow().iter() {
                            let is_cur = k == &applied_key_done;
                            badge_lbl.set_visible(is_cur);
                            if is_cur {
                                tile_b.add_css_class("active");
                            } else {
                                tile_b.remove_css_class("active");
                            }
                        }
                        sh_done.trigger_outputs_refresh();
                    }
                    let msg: String = match (resp, kind) {
                        (Some(DaemonResponse::Ack { .. }), WallpaperKind::Image) => tr(
                            loc,
                            "已应用高清静态壁纸。",
                            "Static wallpaper applied.",
                        )
                        .to_string(),
                        (Some(DaemonResponse::Ack { .. }), WallpaperKind::Video) => {
                            if backends.niridesk_wallpaperd {
                                tr(
                                    loc,
                                    "已交由 niridesk-wallpaperd 硬件加速播放视频壁纸。",
                                    "Video wallpaper started via niridesk-wallpaperd GPU daemon.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已交由桌面守护进程播放视频壁纸。",
                                    "Video wallpaper started via shell daemon.",
                                )
                            }
                            .to_string()
                        }
                        (Some(DaemonResponse::Ack { .. }), _) => {
                            if lwe_installed {
                                tr(
                                    loc,
                                    "已交由桌面守护进程加载动态场景。",
                                    "Dynamic scene started via shell daemon.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已应用该创意工坊场景的高清静态预览图。",
                                    "Applied static preview fallback for this Workshop scene.",
                                )
                            }
                            .to_string()
                        }
                        (Some(DaemonResponse::Error { message, .. }), _) => message,
                        _ => tr(
                            loc,
                            "已保存壁纸选择，将在守护进程启动后生效。",
                            "Selection saved; will activate once shell daemon starts.",
                        )
                        .to_string(),
                    };
                    status_done.set_text(&msg);
                    coord_done.toast(&msg);
                },
            );
        });
    }

    // Wire Next Wallpaper (Cycle)
    {
        let rt = runtime.clone();
        let status_lbl = insp_status;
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
            btn.set_sensitive(false);
            let sock = rt.socket_path.clone();
            let btn_done = btn.clone();
            let status_done = status_lbl.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    tokio::time::timeout(
                        Duration::from_millis(1200),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperCycle),
                    )
                    .await
                    .map_err(|_| {
                        tr(loc, "桌面守护进程响应超时。", "Shell daemon timed out.").to_string()
                    })
                    .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    let msg = match res {
                        Ok(DaemonResponse::Error { message, .. }) => message,
                        Ok(_) => {
                            tr(loc, "已切换至下一张壁纸。", "Switched to next wallpaper.")
                                .to_string()
                        }
                        Err(err) => match loc {
                            UiLocale::ZhCn => format!("切换壁纸失败：{err}"),
                            UiLocale::EnUs => format!("Failed to cycle wallpaper: {err}"),
                        },
                    };
                    status_done.set_text(&msg);
                    coord_done.toast(&msg);
                },
            );
        });
    }
}
