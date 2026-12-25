//! Open local wallpapers folder, manual rescan, and duplicate-file cleanup workflows for
//! `"wallpapers-gallery"`.
//!
//! - **Owns**: binding `open_dir_btn`, `rescan_btn`, and `dedupe_btn` (plus destructive Trash
//!   confirmation via `confirm_destructive`).
//! - **Does NOT own**: SHA-256 duplicate scanning (`niridesk-sys`) or display text sanitization
//!   (`copy_and_sanitize.rs`).
//! - **Safety & lifecycle**: offloads `create_dir_all`, duplicate scanning, and `gio::File::trash`
//!   calls to `spawn_blocking`, keeps raw `PathBuf` untouched for Trash operations, surfaces scan
//!   errors instead of silently reporting zero duplicates, and holds only `glib::WeakRef` handles
//!   inside closures and async completions.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{default_local_wallpapers_dir, find_local_wallpaper_duplicates};

use super::super::super::WallpaperDomainShared;
use super::super::card_shell::GalleryUi;
use super::super::grid_inspector::GridHandles;
use super::copy_and_sanitize::{
    format_dedupe_confirm_copy, format_dedupe_result_message, format_dedupe_scan_error_message,
    format_open_dir_error_message,
};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

fn set_status_weak(status_w: &glib::WeakRef<gtk4::Label>, text: &str) {
    if let Some(lbl) = status_w.upgrade() {
        lbl.set_text(text);
    }
}

pub(super) fn wire_folder_and_dedupe(
    ui: &GalleryUi,
    grid: &GridHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    _shared: &WallpaperDomainShared,
    loc: UiLocale,
) {
    let trigger_rescan = Rc::clone(&grid.trigger_rescan);

    // Wire `Open Folder`.
    {
        let ro = runtime.read_only_mode;
        let rt_dir = runtime.clone();
        let coord_dir = coord.clone();
        let status_w = ui.insp_status.downgrade();
        let pop_w = ui.more_popover.downgrade();
        ui.open_dir_btn.connect_clicked(move |_| {
            if let Some(pop) = pop_w.upgrade() {
                pop.popdown();
            }
            let dir = default_local_wallpapers_dir();
            if ro {
                set_status_weak(
                    &status_w,
                    tr(
                        loc,
                        "预览模式：已跳过打开文件管理器。",
                        "Preview mode: skipped opening file manager.",
                    ),
                );
                return;
            }
            let st_done = status_w.clone();
            coord_dir.spawn_scoped(
                &rt_dir,
                async move {
                    let dir_mk = dir.clone();
                    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&dir_mk))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    Ok::<PathBuf, String>(dir)
                },
                move |res| match res {
                    Ok(dir_ok) => {
                        let Ok(uri) = glib::filename_to_uri(&dir_ok, None) else {
                            set_status_weak(
                                &st_done,
                                tr(
                                    loc,
                                    "无法构建本地壁纸目录 URI。",
                                    "Could not build local wallpaper folder URI.",
                                ),
                            );
                            return;
                        };
                        let st_launch = st_done.clone();
                        gio::AppInfo::launch_default_for_uri_async(
                            &uri,
                            None::<&gio::AppLaunchContext>,
                            gio::Cancellable::NONE,
                            move |launch_res| {
                                if let Err(err) = launch_res {
                                    tracing::warn!(%err, "launch_default_for_uri_async failed for wallpapers dir");
                                    set_status_weak(
                                        &st_launch,
                                        tr(
                                            loc,
                                            "无法启动文件管理器打开本地壁纸目录。",
                                            "Could not launch file manager for local wallpaper folder.",
                                        ),
                                    );
                                }
                            },
                        );
                    }
                    Err(err) => {
                        tracing::warn!(%err, "failed creating local wallpapers directory");
                        let msg = format_open_dir_error_message(&err, loc);
                        set_status_weak(&st_done, &msg);
                    }
                },
            );
        });
    }

    // Wire `Rescan` (disconnect on card destroy to break `trigger_rescan` self-cycle).
    let rescan_sig = {
        let rescan_fn = Rc::clone(&trigger_rescan);
        let pop_w = ui.more_popover.downgrade();
        ui.rescan_btn.connect_clicked(move |_| {
            if let Some(pop) = pop_w.upgrade() {
                pop.popdown();
            }
            rescan_fn(None);
        })
    };
    {
        let rescan_w = ui.rescan_btn.downgrade();
        let rescan_sig_opt = Rc::new(RefCell::new(Some(rescan_sig)));
        ui.card.connect_destroy(move |_| {
            if let Some(btn) = rescan_w.upgrade()
                && let Ok(mut sig) = rescan_sig_opt.try_borrow_mut()
                && let Some(id) = sig.take()
            {
                btn.disconnect(id);
            }
        });
    }

    // Wire `Remove Duplicates…`.
    {
        let rt = runtime.clone();
        let rescan_fn = Rc::clone(&trigger_rescan);
        let status_w = ui.insp_status.downgrade();
        let coord_c = coord.clone();
        let pop_w = ui.more_popover.downgrade();
        let anchor_w = ui.more_menu_btn.downgrade();
        let dedupe_busy = Rc::new(Cell::new(false));
        ui.dedupe_btn.connect_clicked(move |btn| {
            if let Some(pop) = pop_w.upgrade() {
                pop.popdown();
            }
            if rt.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已跳过磁盘查重清理。",
                    "Preview mode: skipped duplicate removal.",
                );
                set_status_weak(&status_w, msg);
                coord_c.toast(msg);
                return;
            }
            if dedupe_busy.get() {
                return;
            }
            dedupe_busy.set(true);
            btn.set_sensitive(false);
            let btn_w = btn.downgrade();
            let anchor_done_w = anchor_w.clone();
            let rt_c = rt.clone();
            let rescan_c = Rc::clone(&rescan_fn);
            let status_c = status_w.clone();
            let coord_done = coord_c.clone();
            let busy_scan = Rc::clone(&dedupe_busy);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        find_local_wallpaper_duplicates(&default_local_wallpapers_dir())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |scan_res| {
                    busy_scan.set(false);
                    if let Some(b) = btn_w.upgrade() {
                        b.set_sensitive(true);
                    }
                    let dups = match scan_res {
                        Ok(list) => list,
                        Err(err) => {
                            tracing::warn!(%err, "failed scanning local wallpaper duplicates");
                            let msg = format_dedupe_scan_error_message(&err, loc);
                            set_status_weak(&status_c, &msg);
                            coord_done.toast(&msg);
                            return;
                        }
                    };
                    if dups.is_empty() {
                        let msg = tr(
                            loc,
                            "本地壁纸目录未发现内容重复的文件。",
                            "No duplicate local wallpapers found.",
                        );
                        set_status_weak(&status_c, msg);
                        coord_done.toast(msg);
                        return;
                    }
                    let count = dups.len();
                    let total_bytes: u64 =
                        dups.iter().fold(0_u64, |acc, (_, sz)| acc.saturating_add(*sz));
                    let (heading, body, accept) = format_dedupe_confirm_copy(count, total_bytes, loc);
                    let anchor_done = anchor_done_w.upgrade();
                    let btn_confirm_w = btn_w.clone();
                    let rt_del = rt_c.clone();
                    let rescan_del = Rc::clone(&rescan_c);
                    let status_del = status_c.clone();
                    let coord_del = coord_done.clone();
                    let busy_confirm = Rc::clone(&busy_scan);
                    confirm_destructive(anchor_done.as_ref(), &heading, &body, accept, move || {
                        if rt_del.read_only_mode || busy_confirm.get() {
                            return;
                        }
                        busy_confirm.set(true);
                        if let Some(b) = btn_confirm_w.upgrade() {
                            b.set_sensitive(false);
                        }
                        let paths: Vec<PathBuf> = dups.into_iter().map(|(p, _)| p).collect();
                        let path_count = paths.len();
                        let btn_fin_w = btn_confirm_w.clone();
                        let rescan_fin = Rc::clone(&rescan_del);
                        let status_fin = status_del.clone();
                        let coord_fin = coord_del.clone();
                        let busy_fin = Rc::clone(&busy_confirm);
                        coord_del.spawn_scoped(
                            &rt_del,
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
                                .unwrap_or_else(|err| {
                                    tracing::warn!(%err, "wallpaper dedupe trash task failed");
                                    (0, path_count)
                                })
                            },
                            move |(trashed, failed)| {
                                busy_fin.set(false);
                                if let Some(b) = btn_fin_w.upgrade() {
                                    b.set_sensitive(true);
                                }
                                let msg = format_dedupe_result_message(trashed, failed, loc);
                                set_status_weak(&status_fin, &msg);
                                coord_fin.toast(&msg);
                                rescan_fin(None);
                            },
                        );
                    });
                },
            );
        });
    }
}
