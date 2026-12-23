//! Workshop rating filter, local wallpaper import, open folder, rescan, deduplication,
//! clear filters, pagination, and search/dropdown wiring for `"wallpapers-gallery"`.

use std::path::PathBuf;
use std::rc::Rc;
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{
    default_local_wallpapers_dir, describe_standalone_media_file, find_local_wallpaper_duplicates,
    import_file_to_local_wallpapers_dir,
};

use super::super::WallpaperDomainShared;
use super::card_shell::GalleryUi;
use super::grid_inspector::GridHandles;
use super::tile_widget::FilterChip;
use crate::domains::{DomainCoordinator, confirm_destructive, set_pill_active};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) fn wire_import_and_filters(
    ui: &GalleryUi,
    grid: &GridHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) {
    let active_chip = ui.active_chip.clone();
    let favorites_only_filter = ui.favorites_only_filter.clone();
    let visible_limit = ui.visible_limit.clone();
    let search_entry = ui.search_entry.clone();
    let type_dd = ui.type_dd.clone();
    let suppress_type_dd = ui.suppress_type_dd.clone();
    let fav_filter_btn = ui.fav_filter_btn.clone();
    let fav_filter_icon = ui.fav_filter_icon.clone();
    let import_file_btn = ui.import_file_btn.clone();
    let open_dir_btn = ui.open_dir_btn.clone();
    let rescan_btn = ui.rescan_btn.clone();
    let dedupe_btn = ui.dedupe_btn.clone();
    let more_menu_btn = ui.more_menu_btn.clone();
    let more_popover = ui.more_popover.clone();
    let rf_everyone_btn = ui.rf_everyone_btn.clone();
    let rf_question_btn = ui.rf_question_btn.clone();
    let rf_mature_btn = ui.rf_mature_btn.clone();
    let insp_status = ui.insp_status.clone();
    let clear_filters_btn = ui.clear_filters_btn.clone();
    let load_more_btn = ui.load_more_btn.clone();
    let rebuild_gallery = Rc::clone(&grid.rebuild_gallery);
    let trigger_rescan = Rc::clone(&grid.trigger_rescan);
    // Wire Workshop age-rating filter toggles
    let persist_rating_filter: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        Rc::new(move || {
            limit_ref.set(72);
            reb();
            if rt.read_only_mode {
                return;
            }
            let rf = sh.wp_state.borrow().rating_filter.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            rt.tokio_rt.spawn(async move {
                let mut g = ctrl.lock().await;
                g.state_mut().rating_filter = rf;
                if let Err(err) = g.save_state() {
                    tracing::warn!(%err, "failed saving wallpaper rating filter");
                }
            });
        })
    };
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let btn = rf_everyone_btn.clone();
        let save_rf = Rc::clone(&persist_rating_filter);
        rf_everyone_btn.connect_clicked(move |_| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.everyone = !g.rating_filter.everyone;
                g.rating_filter.everyone
            };
            set_pill_active(&btn, next);
            save_rf();
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let btn = rf_question_btn.clone();
        let save_rf = Rc::clone(&persist_rating_filter);
        rf_question_btn.connect_clicked(move |_| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.questionable = !g.rating_filter.questionable;
                g.rating_filter.questionable
            };
            set_pill_active(&btn, next);
            save_rf();
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let btn = rf_mature_btn.clone();
        let save_rf = Rc::clone(&persist_rating_filter);
        rf_mature_btn.connect_clicked(move |_| {
            let next = {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.mature = !g.rating_filter.mature;
                g.rating_filter.mature
            };
            set_pill_active(&btn, next);
            save_rf();
        });
    }

    // Wire `Import Local Wallpaper`
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let chip_ref = Rc::clone(&active_chip);
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let type_dd_w = type_dd.clone();
        let sup_dd = Rc::clone(&suppress_type_dd);
        let fav_filter_w = fav_filter_btn.clone();
        let reb = Rc::clone(&rebuild_gallery);
        let status_lbl = insp_status.clone();
        let coord_outer = coord.clone();

        import_file_btn.connect_clicked(move |btn| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "图片与视频壁纸",
                "Image & Video Wallpapers",
            )));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
                "*.bmp", "*.BMP", "*.svg", "*.SVG", "*.gif", "*.GIF", "*.mp4", "*.MP4",
                "*.webm", "*.WEBM", "*.mkv", "*.MKV", "*.mov", "*.MOV", "*.m4v", "*.avi",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "导入壁纸至本地壁纸目录",
                    "Import Wallpaper to Local Folder",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());

            let rt_c = rt.clone();
            let sh_c = sh.clone();
            let chip_c = Rc::clone(&chip_ref);
            let fav_only_c = Rc::clone(&fav_only_ref);
            let type_dd_c = type_dd_w.clone();
            let sup_dd_c = Rc::clone(&sup_dd);
            let fav_btn_c = fav_filter_w.clone();
            let reb_c = Rc::clone(&reb);
            let status_c = status_lbl.clone();
            let import_btn_w = btn.clone();
            let coord_c = coord_outer.clone();

            dialog.open(parent_win.as_ref(), gio::Cancellable::NONE, move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(src_path) = file.path() else {
                    return;
                };
                if rt_c.read_only_mode {
                    let msg = tr(
                        loc,
                        "预览模式：已跳过文件导入。",
                        "Preview mode: skipped file import.",
                    );
                    status_c.set_text(msg);
                    coord_c.toast(msg);
                    return;
                }
                import_btn_w.set_sensitive(false);
                status_c.set_text(tr(
                    loc,
                    "正在校验哈希并导入本地壁纸…",
                    "Hashing and importing local wallpaper...",
                ));
                let rt_bg = rt_c.clone();
                let st_snap = sh_c.wp_state.borrow().clone();
                let sh_done = sh_c.clone();
                let chip_done = Rc::clone(&chip_c);
                let fav_only_done = Rc::clone(&fav_only_c);
                let type_dd_done = type_dd_c.clone();
                let sup_dd_done = Rc::clone(&sup_dd_c);
                let fav_btn_done = fav_btn_c.clone();
                let reb_done = Rc::clone(&reb_c);
                let status_done = status_c.clone();
                let btn_done = import_btn_w.clone();
                let coord_done = coord_c.clone();
                let sock = rt_c.socket_path.clone();
                let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);

                rt_bg.spawn_on_main(
                    async move {
                        let imported = tokio::task::spawn_blocking(move || {
                            let (dest_path, newly_copied) =
                                import_file_to_local_wallpapers_dir(&src_path)
                                    .map_err(|e| e.to_string())?;
                            let item = describe_standalone_media_file(&dest_path, &st_snap)
                                .ok_or_else(|| "unsupported wallpaper media format".to_string())?;
                            Ok::<_, String>((dest_path, newly_copied, item))
                        })
                        .await
                        .map_err(|e| e.to_string())??;
                        let (dest_path, newly_copied, item) = imported;
                        let fixed_root = default_local_wallpapers_dir().display().to_string();
                        {
                            let mut g = ctrl.lock().await;
                            g.state_mut().roots = vec![fixed_root];
                            let _ = g.save_state();
                        }
                        let ipc_resp = tokio::time::timeout(
                            Duration::from_millis(1200),
                            IpcClient::send_oneshot(
                                &sock,
                                DaemonRequest::WallpaperSet {
                                    path: dest_path.to_string_lossy().into_owned(),
                                },
                            ),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok);
                        Ok::<_, String>((item, newly_copied, ipc_resp))
                    },
                    move |outcome| {
                        btn_done.set_sensitive(true);
                        let Ok((item, newly_copied, resp)) = outcome else {
                            let err = outcome.err().unwrap_or_default();
                            let msg = match loc {
                                UiLocale::ZhCn => format!("导入失败：{err}"),
                                UiLocale::EnUs => format!("Import failed: {err}"),
                            };
                            status_done.set_text(&msg);
                            coord_done.toast(&msg);
                            return;
                        };
                        let key = item.canonical_key.clone();
                        sh_done.wp_state.borrow_mut().roots =
                            vec![default_local_wallpapers_dir().display().to_string()];
                        {
                            let mut list = sh_done.library_items.borrow_mut();
                            if !list.iter().any(|it| it.canonical_key == key) {
                                list.insert(0, item);
                            }
                        }
                        *sh_done.selected_key.borrow_mut() = Some(key);
                        chip_done.set(FilterChip::LocalOnly);
                        fav_only_done.set(false);
                        sup_dd_done.set(true);
                        type_dd_done.set_selected(1); // LocalOnly
                        sup_dd_done.set(false);
                        if fav_btn_done.is_active() {
                            fav_btn_done.set_active(false);
                        }
                        reb_done();
                        sh_done.trigger_outputs_refresh();
                        let msg = match (newly_copied, resp, loc) {
                            (true, Some(DaemonResponse::Ack { .. }), UiLocale::ZhCn) => {
                                "已导入本地壁纸目录并立即应用。"
                            }
                            (false, Some(DaemonResponse::Ack { .. }), UiLocale::ZhCn) => {
                                "检测到内容完全相同的壁纸，已自动去重并应用已有文件。"
                            }
                            (true, _, UiLocale::ZhCn) => {
                                "已导入本地壁纸目录（未连接到桌面守护进程）。"
                            }
                            (false, _, UiLocale::ZhCn) => {
                                "检测到相同壁纸，已自动去重并选中已有文件。"
                            }
                            (true, Some(DaemonResponse::Ack { .. }), UiLocale::EnUs) => {
                                "Imported into local wallpaper directory and applied."
                            }
                            (false, Some(DaemonResponse::Ack { .. }), UiLocale::EnUs) => {
                                "Identical file already exists; deduplicated and applied existing wallpaper."
                            }
                            (true, _, UiLocale::EnUs) => {
                                "Imported into local wallpaper directory; shell daemon unreachable."
                            }
                            (false, _, UiLocale::EnUs) => {
                                "Identical file already exists; deduplicated and selected existing wallpaper."
                            }
                        };
                        status_done.set_text(msg);
                        coord_done.toast(msg);
                    },
                );
            });
        });
    }

    // Wire `Open Folder`
    {
        let ro = runtime.read_only_mode;
        let rt_dir = runtime.clone();
        let coord_dir = coord.clone();
        let status_lbl = insp_status.clone();
        let pop = more_popover.clone();
        open_dir_btn.connect_clicked(move |_| {
            pop.popdown();
            let dir = default_local_wallpapers_dir();
            if ro {
                status_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过打开文件管理器。",
                    "Preview mode: skipped opening file manager.",
                ));
                return;
            }
            let st_done = status_lbl.clone();
            coord_dir.spawn_scoped(
                &rt_dir,
                async move {
                    let dir_mk = dir.clone();
                    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&dir_mk))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    Ok::<std::path::PathBuf, String>(dir)
                },
                move |res| match res {
                    Ok(dir_ok) => {
                        let Ok(uri) = glib::filename_to_uri(&dir_ok, None) else {
                            st_done.set_text(tr(
                                loc,
                                "无法构建本地壁纸目录 URI。",
                                "Could not build local wallpaper folder URI.",
                            ));
                            return;
                        };
                        if let Err(err) = gio::AppInfo::launch_default_for_uri(
                            &uri,
                            None::<&gio::AppLaunchContext>,
                        ) {
                            tracing::warn!(%err, "launch_default_for_uri failed for wallpapers dir");
                            st_done.set_text(tr(
                                loc,
                                "无法启动文件管理器打开本地壁纸目录。",
                                "Could not launch file manager for local wallpaper folder.",
                            ));
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, "failed creating local wallpapers directory");
                        let msg = match loc {
                            UiLocale::ZhCn => format!("无法创建本地壁纸目录：{err}"),
                            UiLocale::EnUs => {
                                format!("Could not create local wallpaper folder: {err}")
                            }
                        };
                        st_done.set_text(&msg);
                    }
                },
            );
        });
    }

    // Wire `Rescan` and `Remove Duplicates…`
    {
        let rescan_fn = Rc::clone(&trigger_rescan);
        let pop = more_popover.clone();
        rescan_btn.connect_clicked(move |_| {
            pop.popdown();
            rescan_fn(None);
        });
    }
    {
        let rt = runtime.clone();
        let rescan_fn = Rc::clone(&trigger_rescan);
        let status_lbl = insp_status.clone();
        let coord_c = coord.clone();
        let pop = more_popover;
        let anchor_btn = more_menu_btn;
        dedupe_btn.connect_clicked(move |btn| {
            pop.popdown();
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已跳过磁盘查重清理。",
                    "Preview mode: skipped duplicate removal.",
                );
                status_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let anchor_done = anchor_btn.clone();
            let rt_c = rt.clone();
            let rescan_c = Rc::clone(&rescan_fn);
            let status_c = status_lbl.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(|| {
                        find_local_wallpaper_duplicates(&default_local_wallpapers_dir())
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                },
                move |dups| {
                    btn_done.set_sensitive(true);
                    if dups.is_empty() {
                        let msg = tr(
                            loc,
                            "本地壁纸目录未发现内容重复的文件。",
                            "No duplicate local wallpapers found.",
                        );
                        status_c.set_text(msg);
                        coord_done.toast(msg);
                        return;
                    }
                    let count = dups.len();
                    let total_bytes: u64 = dups.iter().map(|(_, sz)| *sz).sum();
                    let size_str = format_bytes_compact(total_bytes);
                    let heading = match loc {
                        UiLocale::ZhCn => format!("将 {count} 个重复壁纸移至回收站？"),
                        UiLocale::EnUs => format!("Move {count} Duplicate Wallpapers to Trash?"),
                    };
                    let body = match loc {
                        UiLocale::ZhCn => {
                            format!("检测到 {count} 个完全相同的本地重复文件（共占用 {size_str}），清理后各组仍保留一份原文件。文件将移入回收站而非永久删除。")
                        }
                        UiLocale::EnUs => {
                            format!("Found {count} byte-identical duplicate files ({size_str} total). One original copy of each file will be kept, and duplicates will be moved to Trash.")
                        }
                    };
                    let accept = tr(loc, "移至回收站", "Move to Trash");
                    let btn_confirm = btn_done.clone();
                    let rt_del = rt_c.clone();
                    let rescan_del = Rc::clone(&rescan_c);
                    let status_del = status_c.clone();
                    let coord_del = coord_done.clone();
                    confirm_destructive(Some(&anchor_done), &heading, &body, accept, move || {
                        btn_confirm.set_sensitive(false);
                        let paths: Vec<PathBuf> = dups.into_iter().map(|(p, _)| p).collect();
                        let btn_fin = btn_confirm.clone();
                        let rescan_fin = Rc::clone(&rescan_del);
                        let status_fin = status_del.clone();
                        let coord_fin = coord_del.clone();
                        rt_del.spawn_on_main(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    let mut trashed = 0_usize;
                                    let mut failed = 0_usize;
                                    for path in paths {
                                        if gio::File::for_path(&path)
                                            .trash(gio::Cancellable::NONE)
                                            .is_ok()
                                        {
                                            trashed += 1;
                                        } else {
                                            failed += 1;
                                        }
                                    }
                                    (trashed, failed)
                                })
                                .await
                                .unwrap_or((0, 0))
                            },
                            move |(trashed, failed)| {
                                btn_fin.set_sensitive(true);
                                let msg = match (loc, failed) {
                                    (UiLocale::ZhCn, 0) => {
                                        format!("已将 {trashed} 个重复壁纸移入回收站。")
                                    }
                                    (UiLocale::ZhCn, f) => {
                                        format!("已移入回收站 {trashed} 个文件，另有 {f} 个移动失败。")
                                    }
                                    (UiLocale::EnUs, 0) => {
                                        format!("Moved {trashed} duplicate wallpaper(s) to Trash.")
                                    }
                                    (UiLocale::EnUs, f) => {
                                        format!("Trashed {trashed} file(s); {f} failed.")
                                    }
                                };
                                status_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                rescan_fin(None);
                            },
                        );
                    });
                },
            );
        });
    }

    // Wire `Clear Filters` button
    {
        let chip_ref = Rc::clone(&active_chip);
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let limit_ref = Rc::clone(&visible_limit);
        let type_dd_w = type_dd.clone();
        let sup_dd = Rc::clone(&suppress_type_dd);
        let fav_filter_w = fav_filter_btn.clone();
        let st_ref = Rc::clone(&shared.wp_state);
        let search_w = search_entry.clone();
        let rf_e = rf_everyone_btn;
        let rf_q = rf_question_btn;
        let rf_m = rf_mature_btn;
        let save_rf = Rc::clone(&persist_rating_filter);
        clear_filters_btn.connect_clicked(move |_| {
            chip_ref.set(FilterChip::All);
            fav_only_ref.set(false);
            limit_ref.set(72);
            sup_dd.set(true);
            type_dd_w.set_selected(0);
            sup_dd.set(false);
            if fav_filter_w.is_active() {
                fav_filter_w.set_active(false);
            }
            {
                let mut g = st_ref.borrow_mut();
                g.rating_filter.everyone = true;
                g.rating_filter.questionable = true;
                g.rating_filter.mature = true;
            }
            set_pill_active(&rf_e, true);
            set_pill_active(&rf_q, true);
            set_pill_active(&rf_m, true);
            search_w.set_text("");
            save_rf();
        });
    }

    // Wire Load More pagination button
    {
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        load_more_btn.connect_clicked(move |_| {
            limit_ref.set(limit_ref.get().saturating_add(72));
            reb();
        });
    }

    // Wire type/source DropDown, Favorites toggle, & search
    {
        let chip_ref = Rc::clone(&active_chip);
        let limit_ref = Rc::clone(&visible_limit);
        let sup_dd = Rc::clone(&suppress_type_dd);
        let reb = Rc::clone(&rebuild_gallery);
        type_dd.connect_selected_notify(move |dd| {
            if sup_dd.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let target = FilterChip::DROPDOWN
                .get(idx)
                .copied()
                .unwrap_or(FilterChip::All);
            chip_ref.set(target);
            limit_ref.set(72);
            reb();
        });
    }
    {
        let fav_only_ref = Rc::clone(&favorites_only_filter);
        let limit_ref = Rc::clone(&visible_limit);
        let icon_w = fav_filter_icon;
        let reb = Rc::clone(&rebuild_gallery);
        fav_filter_btn.connect_toggled(move |tb| {
            let active = tb.is_active();
            fav_only_ref.set(active);
            icon_w.set_icon_name(Some(if active {
                "starred-symbolic"
            } else {
                "non-starred-symbolic"
            }));
            limit_ref.set(72);
            reb();
        });
    }
    {
        let limit_ref = Rc::clone(&visible_limit);
        let reb = Rc::clone(&rebuild_gallery);
        let search_seq = Rc::new(Cell::new(0_u64));
        search_entry.connect_search_changed(move |_| {
            limit_ref.set(72);
            let seq = search_seq.get().wrapping_add(1);
            search_seq.set(seq);
            let seq_check = Rc::clone(&search_seq);
            let reb_c = Rc::clone(&reb);
            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                if seq_check.get() == seq {
                    reb_c();
                }
            });
        });
    }

}
