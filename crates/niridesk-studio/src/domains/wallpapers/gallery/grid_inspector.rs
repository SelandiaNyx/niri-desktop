//! Inspector pane updater, paginated gallery `FlowBox` builder, refresh hook,
//! and async library rescan helper for `"wallpapers-gallery"`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WallpaperFitMode, WallpaperKind, WallpaperLibraryFilter, WallpaperSource,
    filter_wallpaper_items, resolve_effective_fit_mode, scan_wallpaper_library,
};

use super::super::{
    WallpaperDomainShared, format_wallpaper_backend_badge, load_thumbnail_async,
    set_flow_children_unfocusable,
};
use super::card_shell::GalleryUi;
use super::tile_widget::{
    FilterChip, GalleryTileContext, build_gallery_tile, format_inspector_fit_hint,
    sync_favorite_button, sync_playlist_button,
};
use crate::domains::{DomainCoordinator, set_badge_state};
use crate::i18n_helpers::{
    format_bytes_compact, localize_wallpaper_tags, localize_wallpaper_title,
    wallpaper_aspect_label, wallpaper_kind_label, wallpaper_resolution_label,
    wallpaper_source_label,
};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct GridHandles {
    pub(super) update_inspector: Rc<dyn Fn()>,
    pub(super) rebuild_gallery: Rc<dyn Fn()>,
    pub(super) trigger_rescan: Rc<dyn Fn(Option<String>)>,
}

pub(super) fn wire_grid_and_inspector(
    ui: &GalleryUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> GridHandles {
    let active_chip = ui.active_chip.clone();
    let favorites_only_filter = ui.favorites_only_filter.clone();
    let visible_limit = ui.visible_limit.clone();
    let search_entry = ui.search_entry.clone();
    let backend_badge = ui.backend_badge.clone();
    let rescan_btn = ui.rescan_btn.clone();
    let gallery_scroll = ui.gallery_scroll.clone();
    let flow = ui.flow.clone();
    let insp_pic = ui.insp_pic.clone();
    let insp_title = ui.insp_title.clone();
    let insp_badges = ui.insp_badges.clone();
    let insp_kind_badge = ui.insp_kind_badge.clone();
    let insp_res_badge = ui.insp_res_badge.clone();
    let insp_meta = ui.insp_meta.clone();
    let insp_tags = ui.insp_tags.clone();
    let item_fit_choices = ui.item_fit_choices;
    let item_fit_dd = ui.item_fit_dd.clone();
    let suppress_fit_dd = ui.suppress_fit_dd.clone();
    let insp_fit_hint = ui.insp_fit_hint.clone();
    let fav_btn = ui.fav_btn.clone();
    let fav_icon = ui.fav_icon.clone();
    let playlist_btn = ui.playlist_btn.clone();
    let playlist_icon = ui.playlist_icon.clone();
    let apply_wp_btn = ui.apply_wp_btn.clone();
    let insp_status = ui.insp_status.clone();
    let empty_gallery_box = ui.empty_gallery_box.clone();
    let empty_lbl = ui.empty_lbl.clone();
    let load_more_btn = ui.load_more_btn.clone();
    let filtered_keys = ui.filtered_keys.clone();
    let tile_widgets = ui.tile_widgets.clone();
    let tile_pics = ui.tile_pics.clone();
    let gallery_seq = ui.gallery_seq.clone();
    let apply_busy = ui.apply_busy.clone();
    let insp_pic_seq = ui.insp_pic_seq.clone();
    let lwe_installed = ui.lwe_installed;
    let update_inspector: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let fk_ref = Rc::clone(&filtered_keys);
        let item_fit_dd_w = item_fit_dd.clone();
        let sup_fit_dd = Rc::clone(&suppress_fit_dd);
        let insp_pic = insp_pic.clone();
        let insp_seq_ref = Rc::clone(&insp_pic_seq);
        let insp_title = insp_title.clone();
        let insp_badges = insp_badges.clone();
        let insp_kind_badge = insp_kind_badge.clone();
        let insp_res_badge = insp_res_badge.clone();
        let insp_meta = insp_meta.clone();
        let insp_tags = insp_tags.clone();
        let insp_fit_hint = insp_fit_hint.clone();
        let fav_btn = fav_btn.clone();
        let fav_icon_insp = fav_icon.clone();
        let pl_btn_insp = playlist_btn.clone();
        let pl_icon_insp = playlist_icon.clone();
        let apply_btn = apply_wp_btn.clone();
        let apply_busy_ref = Rc::clone(&apply_busy);
        let insp_status_ref = insp_status.clone();
        let last_insp_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        Rc::new(move || {
            let req_seq = insp_seq_ref.get().wrapping_add(1);
            insp_seq_ref.set(req_seq);

            let (item_opt, idx_val, per_override, eff_disp, in_playlist) = {
                let items = sh.library_items.borrow();
                let visible_keys = fk_ref.borrow();
                let sel = sh.selected_key.borrow().clone();
                let found = sel.as_deref().and_then(|k| {
                    items.iter().enumerate().find(|(_, it)| {
                        (it.canonical_key == k || it.media_path.to_string_lossy() == k)
                            && visible_keys.iter().any(|vk| vk == &it.canonical_key)
                    })
                });
                if let Some((idx, it)) = found {
                    let g = sh.wp_state.borrow();
                    (
                        Some(it.clone()),
                        idx,
                        g.per_wallpaper_alignment(&it.canonical_key),
                        g.effective_display_for(Some(&it.canonical_key)),
                        g.is_in_playlist(&it.canonical_key),
                    )
                } else {
                    (
                        None,
                        0,
                        None,
                        Default::default(),
                        false,
                    )
                }
            };

            let Some(item) = item_opt else {
                let visible_empty = fk_ref.borrow().is_empty();
                insp_pic.set_paintable(gdk4::Paintable::NONE);
                insp_pic.set_visible(false);
                insp_badges.set_visible(false);
                insp_title.set_text(if visible_empty {
                    tr(loc, "暂无匹配壁纸", "No Matching Wallpapers")
                } else {
                    tr(loc, "未选择壁纸", "No Wallpaper Selected")
                });
                insp_title.set_tooltip_text(None);
                insp_meta.set_text("");
                insp_tags.set_text("");
                insp_fit_hint.set_text("");
                item_fit_dd_w.set_sensitive(false);
                apply_btn.set_sensitive(false);
                fav_btn.set_sensitive(false);
                pl_btn_insp.set_sensitive(false);
                insp_status_ref.set_text("");
                *last_insp_key.borrow_mut() = None;
                sh.notify_selection_changed();
                return;
            };

            let key_changed = last_insp_key.borrow().as_deref() != Some(item.canonical_key.as_str());
            if key_changed {
                *last_insp_key.borrow_mut() = Some(item.canonical_key.clone());
                insp_status_ref.set_text("");
            }

            insp_pic.set_visible(true);
            insp_badges.set_visible(true);
            item_fit_dd_w.set_sensitive(true);
            apply_btn.set_sensitive(!apply_busy_ref.get());
            fav_btn.set_sensitive(true);
            pl_btn_insp.set_sensitive(true);

            let display_title = localize_wallpaper_title(&item, idx_val, loc);
            insp_title.set_text(&display_title);
            insp_title.set_tooltip_text(Some(&display_title));
            insp_kind_badge.set_text(wallpaper_kind_label(item.kind, loc));
            insp_res_badge.set_text(&wallpaper_resolution_label(
                item.resolution,
                item.dimensions,
                loc,
            ));

            let src_txt = wallpaper_source_label(item.source, loc);
            let asp_txt = wallpaper_aspect_label(item.aspect, loc);
            let size_txt = format_bytes_compact(item.file_size_bytes);
            insp_meta.set_text(&match loc {
                UiLocale::ZhCn => format!("来源：{src_txt} · {asp_txt} · {size_txt}"),
                UiLocale::EnUs => format!("Source: {src_txt} · {asp_txt} · {size_txt}"),
            });

            let tags_txt = localize_wallpaper_tags(&item.tags, loc);
            insp_tags.set_text(&match loc {
                UiLocale::ZhCn => format!("标签：{tags_txt}"),
                UiLocale::EnUs => format!("Tags: {tags_txt}"),
            });

            let fit_idx = item_fit_choices
                .iter()
                .position(|(opt, _)| *opt == per_override)
                .unwrap_or(0) as u32;
            sup_fit_dd.set(true);
            item_fit_dd_w.set_selected(fit_idx);
            sup_fit_dd.set(false);
            let effective = resolve_effective_fit_mode(
                eff_disp.fit_mode(),
                item.dimensions,
                sh.primary_out_dims,
            );
            insp_pic.set_content_fit(match effective {
                WallpaperFitMode::Cover | WallpaperFitMode::Auto => gtk4::ContentFit::Cover,
                WallpaperFitMode::Stretch => gtk4::ContentFit::Fill,
                WallpaperFitMode::Contain | WallpaperFitMode::Center => gtk4::ContentFit::Contain,
            });
            insp_fit_hint.set_text(&format_inspector_fit_hint(
                eff_disp.fit_mode(),
                effective,
                loc,
            ));

            sync_favorite_button(&fav_btn, &fav_icon_insp, item.favorite, loc);
            sync_playlist_button(&pl_btn_insp, &pl_icon_insp, in_playlist, loc);
            if matches!(item.kind, WallpaperKind::Scene | WallpaperKind::Web) && !lwe_installed {
                insp_status_ref.set_text(tr(
                    loc,
                    "当前创意工坊动态场景将以高清静态预览图展示。",
                    "This Workshop scene displays via static preview fallback.",
                ));
            }

            if let Some(preview) = item.effective_preview_image().map(PathBuf::from) {
                load_thumbnail_async(
                    &rt,
                    &insp_pic,
                    preview,
                    640,
                    360,
                    Some((Rc::clone(&insp_seq_ref), req_seq)),
                    Some(&sh.thumb_cache),
                );
            } else {
                insp_pic.set_paintable(gdk4::Paintable::NONE);
            }

            sh.notify_selection_changed();
        })
    };

    let rebuild_gallery: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let fk_ref = Rc::clone(&filtered_keys);
        let tw_ref = Rc::clone(&tile_widgets);
        let pics_ref = Rc::clone(&tile_pics);
        let g_seq_ref = Rc::clone(&gallery_seq);
        let chip_ref = Rc::clone(&active_chip);
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let limit_ref = Rc::clone(&visible_limit);
        let search_w = search_entry.clone();
        let flow_w = flow.clone();
        let scroll_w = gallery_scroll.clone();
        let empty_w = empty_gallery_box;
        let empty_lbl_w = empty_lbl;
        let more_btn = load_more_btn.clone();
        let upd_insp = Rc::clone(&update_inspector);

        Rc::new(move || {
            for old_pic in pics_ref.borrow_mut().drain(..) {
                old_pic.set_paintable(gdk4::Paintable::NONE);
            }
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }
            tw_ref.borrow_mut().clear();
            let g_seq = g_seq_ref.get().wrapping_add(1);
            g_seq_ref.set(g_seq);

            let chip = chip_ref.get();
            let fav_only = fav_only_ref.get();
            let filter = WallpaperLibraryFilter {
                kind: match chip {
                    FilterChip::All
                    | FilterChip::LocalOnly
                    | FilterChip::WorkshopOnly
                    | FilterChip::Scene
                    | FilterChip::FavoritesOnly
                    | FilterChip::PlaylistOnly => None,
                    FilterChip::StaticImage => Some(WallpaperKind::Image),
                    FilterChip::Video => Some(WallpaperKind::Video),
                },
                source: match chip {
                    FilterChip::LocalOnly => Some(WallpaperSource::Local),
                    FilterChip::WorkshopOnly => Some(WallpaperSource::SteamWorkshop),
                    _ => None,
                },
                aspect: None,
                favorites_only: fav_only || chip == FilterChip::FavoritesOnly,
                query: search_w.text().to_string(),
            };

            let items_guard = sh.library_items.borrow();
            let st_guard = sh.wp_state.borrow();
            let local_total = items_guard
                .iter()
                .filter(|i| i.source == WallpaperSource::Local)
                .count();
            let mut filtered =
                filter_wallpaper_items(&items_guard, &filter, &st_guard.rating_filter);
            if chip == FilterChip::Scene {
                filtered.retain(|i| matches!(i.kind, WallpaperKind::Scene | WallpaperKind::Web));
            }
            if chip == FilterChip::PlaylistOnly {
                filtered.retain(|i| st_guard.is_in_playlist(&i.canonical_key));
            }
            if chip == FilterChip::All {
                filtered.sort_by(|a, b| {
                    b.favorite
                        .cmp(&a.favorite)
                        .then_with(|| {
                            (b.source == WallpaperSource::Local)
                                .cmp(&(a.source == WallpaperSource::Local))
                        })
                        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                });
            }

            sh.hero_badge.set_text(&match loc {
                UiLocale::ZhCn => format!(
                    "显示 {} / {} 项（本地 {}）",
                    filtered.len(),
                    items_guard.len(),
                    local_total
                ),
                UiLocale::EnUs => format!(
                    "{} / {} Items ({} Local)",
                    filtered.len(),
                    items_guard.len(),
                    local_total
                ),
            });

            *fk_ref.borrow_mut() = filtered.iter().map(|i| i.canonical_key.clone()).collect();
            let sel_visible = sh.selected_key.borrow().as_deref().is_some_and(|k| {
                filtered
                    .iter()
                    .any(|i| i.canonical_key == k || i.media_path.to_string_lossy() == k)
            });
            if !sel_visible {
                *sh.selected_key.borrow_mut() =
                    filtered.first().map(|first| first.canonical_key.clone());
            }

            let cur_sel = sh.selected_key.borrow().clone();
            let total_matched = filtered.len();
            if total_matched == 0 {
                if chip == FilterChip::PlaylistOnly
                    && st_guard.playlist.items.is_empty()
                    && search_w.text().trim().is_empty()
                {
                    empty_lbl_w.set_text(tr(
                        loc,
                        "播放列表当前为空，可在壁纸详情中点击“加入播放列表”。",
                        "The rotation playlist is empty. Select any wallpaper to add it to the queue.",
                    ));
                } else {
                    empty_lbl_w.set_text(tr(
                        loc,
                        "当前筛选条件没有匹配的壁纸。",
                        "No wallpapers match the current filters.",
                    ));
                }
            }
            empty_w.set_visible(total_matched == 0);
            scroll_w.set_visible(total_matched > 0);

            let cur_limit = limit_ref.get().max(72);
            let shown_count = total_matched.min(cur_limit);
            if total_matched > shown_count {
                let remaining = total_matched - shown_count;
                more_btn.set_label(&match loc {
                    UiLocale::ZhCn => {
                        format!("加载更多（已显示 {shown_count} / {total_matched}，剩余 {remaining} 项）")
                    }
                    UiLocale::EnUs => {
                        format!("Load More ({shown_count} / {total_matched} shown, {remaining} remaining)")
                    }
                });
                more_btn.set_visible(true);
            } else {
                more_btn.set_visible(false);
            }

            let cur_applied = sh.active_applied_key.borrow().clone();
            let tile_ctx = GalleryTileContext {
                runtime: &rt,
                locale: loc,
                seq_guard: Some((Rc::clone(&g_seq_ref), g_seq)),
                thumb_cache: Some(&sh.thumb_cache),
            };
            for (idx, item) in filtered.into_iter().take(cur_limit).enumerate() {
                let is_sel = cur_sel
                    .as_deref()
                    .is_some_and(|k| k == item.canonical_key || k == item.media_path.to_string_lossy());
                let is_applied = cur_applied
                    .as_deref()
                    .is_some_and(|k| k == item.canonical_key || k == item.media_path.to_string_lossy());
                let (tile, pic, fav_icon, active_badge) =
                    build_gallery_tile(&tile_ctx, item, idx, is_sel, is_applied);
                pics_ref.borrow_mut().push(pic);
                let key = item.canonical_key.clone();
                let sel_c = Rc::clone(&sh.selected_key);
                let tw_c = Rc::clone(&tw_ref);
                let upd_c = Rc::clone(&upd_insp);

                tile.connect_clicked(move |_| {
                    *sel_c.borrow_mut() = Some(key.clone());
                    for (k, (b, _, _)) in tw_c.borrow().iter() {
                        if k == &key {
                            b.add_css_class("selected");
                        } else {
                            b.remove_css_class("selected");
                        }
                    }
                    upd_c();
                });

                flow_w.insert(&tile, -1);
                tw_ref
                    .borrow_mut()
                    .insert(item.canonical_key.clone(), (tile, fav_icon, active_badge));
            }
            set_flow_children_unfocusable(&flow_w);

            drop(st_guard);
            drop(items_guard);
            upd_insp();
        })
    };

    rebuild_gallery();

    // Register gallery refresh hook so Subtab 3 / Subtab 4 edits synchronize cleanly.
    {
        let sh = shared.clone();
        let chip_ref = Rc::clone(&active_chip);
        let reb = Rc::clone(&rebuild_gallery);
        let fk_ref = Rc::clone(&filtered_keys);
        let tw_ref = Rc::clone(&tile_widgets);
        let pl_btn_c = playlist_btn.clone();
        let pl_icon_c = playlist_icon.clone();

        shared.set_gallery_refresh_hook(Rc::new(move || {
            if chip_ref.get() == FilterChip::PlaylistOnly {
                reb();
                return;
            }
            let (sel_in_pl, applied_key) = {
                let sel = sh.selected_key.borrow().clone();
                let in_pl = sel
                    .as_deref()
                    .is_some_and(|k| sh.wp_state.borrow().is_in_playlist(k));
                let app = sh.active_applied_key.borrow().clone();
                (in_pl, app)
            };
            if !fk_ref.borrow().is_empty() {
                sync_playlist_button(&pl_btn_c, &pl_icon_c, sel_in_pl, loc);
            }
            for (k, (tile_b, _, badge_lbl)) in tw_ref.borrow().iter() {
                let is_cur = applied_key.as_deref() == Some(k.as_str());
                badge_lbl.set_visible(is_cur);
                if is_cur {
                    tile_b.add_css_class("active");
                } else {
                    tile_b.remove_css_class("active");
                }
            }
        }));
    }

    // Shared safe async library rescan helper
    let trigger_rescan: Rc<dyn Fn(Option<String>)> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let reb = Rc::clone(&rebuild_gallery);
        let status_lbl = insp_status.clone();
        let rescan_w = rescan_btn.clone();
        let backend_badge_r = backend_badge.clone();
        let coord_c = coord.clone();
        Rc::new(move |select_after: Option<String>| {
            let snap = sh.wp_state.borrow().clone();
            let sh_done = sh.clone();
            let reb_c = Rc::clone(&reb);
            let status_c = status_lbl.clone();
            let btn_done = rescan_w.clone();
            let badge_done = backend_badge_r.clone();
            let coord_done = coord_c.clone();
            rescan_w.set_sensitive(false);
            status_lbl.set_text(tr(loc, "正在扫描壁纸目录…", "Scanning wallpaper library..."));
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || scan_wallpaper_library(&snap, &[]))
                        .await
                        .ok()
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    let Some(scanned) = res else {
                        let err_msg = tr(
                            loc,
                            "壁纸库扫描失败，请稍后重试。",
                            "Wallpaper library scan failed.",
                        );
                        status_c.set_text(err_msg);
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
                    set_badge_state(&badge_done, b_kind, b_txt);
                    badge_done.set_tooltip_text(Some(b_tip));
                    *sh_done.library_items.borrow_mut() = scanned.items;
                    if let Some(k) = select_after {
                        *sh_done.selected_key.borrow_mut() = Some(k);
                    }
                    reb_c();
                    sh_done.notify_playlist_changed();
                    sh_done.trigger_outputs_refresh();
                    let msg = match loc {
                        UiLocale::ZhCn => {
                            format!("扫描完成：共 {total_n} 项（本地 {local_n} 项）。")
                        }
                        UiLocale::EnUs => {
                            format!("Scan complete: {total_n} items ({local_n} local).")
                        }
                    };
                    status_c.set_text(&msg);
                    coord_done.toast(&msg);
                },
            );
        })
    };


    GridHandles {
        update_inspector,
        rebuild_gallery,
        trigger_rescan,
    }
}
