//! Local wallpaper import workflow (`gtk4::FileDialog` -> SHA-256 copy -> IPC apply -> sync)
//! for `"wallpapers-gallery"`.
//!
//! - **Owns**: binding `import_file_btn` to pick an image/video, copy/deduplicate into
//!   `~/Pictures/Wallpapers` on a blocking worker, preserve every user scan root, send
//!   `DaemonRequest::WallpaperSet`, and update gallery selection/filters on completion.
//! - **Does NOT own**: file-copy/hash algorithms (`niridesk-sys`) or text sanitization
//!   (`copy_and_sanitize.rs`).
//! - **Safety & lifecycle**: keeps raw `src_path`/`dest_path` `PathBuf` untouched for backend
//!   operations, sanitizes errors only at UI display boundaries, offloads blocking copy/metadata
//!   work to `spawn_blocking`, and stores only `glib::WeakRef` handles in async callbacks.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, UiLocale, WallpaperResult};
use niridesk_sys::{describe_standalone_media_file, import_file_to_local_wallpapers_dir};

use super::super::super::{WallpaperDomainShared, selection};
use super::super::card_shell::GalleryUi;
use super::super::grid_inspector::GridHandles;
use super::super::tile_widget::FilterChip;
use super::copy_and_sanitize::{format_import_error_message, format_import_outcome_message};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[derive(Clone)]
struct WeakImportWidgets {
    import_btn: glib::WeakRef<gtk4::Button>,
    status_lbl: glib::WeakRef<gtk4::Label>,
    type_dd: glib::WeakRef<gtk4::DropDown>,
    fav_filter_btn: glib::WeakRef<gtk4::ToggleButton>,
}

impl WeakImportWidgets {
    fn from_ui(ui: &GalleryUi) -> Self {
        Self {
            import_btn: ui.import_file_btn.downgrade(),
            status_lbl: ui.insp_status.downgrade(),
            type_dd: ui.type_dd.downgrade(),
            fav_filter_btn: ui.fav_filter_btn.downgrade(),
        }
    }

    fn set_status(&self, text: &str) {
        if let Some(lbl) = self.status_lbl.upgrade() {
            lbl.set_text(text);
        }
    }

    fn set_import_sensitive(&self, sensitive: bool) {
        if let Some(btn) = self.import_btn.upgrade() {
            btn.set_sensitive(sensitive);
        }
    }
}

pub(super) fn wire_import_local(
    ui: &GalleryUi,
    grid: &GridHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let sh = shared.clone();
    let chip_ref = Rc::clone(&ui.active_chip);
    let fav_only_ref = Rc::clone(&ui.favorites_only_filter);
    let sup_dd = Rc::clone(&ui.suppress_type_dd);
    let reb = Rc::clone(&grid.rebuild_gallery);
    let widgets = WeakImportWidgets::from_ui(ui);
    let coord_outer = coord.clone();

    ui.import_file_btn.connect_clicked(move |btn| {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some(tr(loc, "图片与视频壁纸", "Image & Video Wallpapers")));
        for pat in [
            "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP", "*.bmp",
            "*.BMP", "*.svg", "*.SVG", "*.gif", "*.GIF", "*.mp4", "*.MP4", "*.webm", "*.WEBM",
            "*.mkv", "*.MKV", "*.mov", "*.MOV", "*.m4v", "*.avi",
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
        let sup_dd_c = Rc::clone(&sup_dd);
        let reb_c = Rc::clone(&reb);
        let widgets_c = widgets.clone();
        let coord_c = coord_outer.clone();

        dialog.open(parent_win.as_ref(), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else {
                return;
            };
            // Keep the raw OS PathBuf untouched for backend import and IPC WallpaperSet.
            let Some(src_path) = file.path() else {
                return;
            };
            if rt_c.read_only_mode {
                let msg = tr(
                    loc,
                    "预览模式：已跳过文件导入。",
                    "Preview mode: skipped file import.",
                );
                widgets_c.set_status(msg);
                coord_c.toast(msg);
                return;
            }
            let Some(pending) = selection::begin(&sh_c, &coord_c, loc) else {
                return;
            };
            widgets_c.set_import_sensitive(false);
            widgets_c.set_status(tr(
                loc,
                "正在校验哈希并导入本地壁纸…",
                "Hashing and importing local wallpaper...",
            ));
            let rt_bg = rt_c.clone();
            let st_snap = sh_c.wp_state.borrow().clone();
            let sh_done = sh_c.clone();
            let chip_done = Rc::clone(&chip_c);
            let fav_only_done = Rc::clone(&fav_only_c);
            let sup_dd_done = Rc::clone(&sup_dd_c);
            let reb_done = Rc::clone(&reb_c);
            let widgets_done = widgets_c.clone();
            let coord_done = coord_c.clone();
            let sock = rt_c.socket_path.clone();
            let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
            let unsupported_err = tr(
                loc,
                "不支持的壁纸媒体格式",
                "unsupported wallpaper media format",
            );

            coord_c.spawn_scoped(
                &rt_bg,
                async move {
                    let imported = tokio::task::spawn_blocking(move || {
                        let (dest_path, newly_copied) =
                            import_file_to_local_wallpapers_dir(&src_path)
                                .map_err(|e| e.to_string())?;
                        let item = describe_standalone_media_file(&dest_path, &st_snap)
                            .ok_or_else(|| unsupported_err.to_string())?;
                        Ok::<_, String>((dest_path, newly_copied, item))
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    let (dest_path, newly_copied, item) = imported;
                    // The scanner already includes this directory. Import is
                    // independent of, and must not overwrite, configured roots.
                    let Some(path) = dest_path.to_str() else {
                        return Ok::<_, String>((item, newly_copied, None));
                    };
                    let receipt = selection::submit(
                        sock,
                        ctrl,
                        DaemonRequest::WallpaperSet {
                            path: path.to_owned(),
                        },
                    )
                    .await;
                    Ok((item, newly_copied, Some(receipt)))
                },
                move |outcome| {
                    drop(pending);
                    widgets_done.set_import_sensitive(true);
                    let (item, newly_copied, resp) = match outcome {
                        Ok(val) => val,
                        Err(err) => {
                            let msg = format_import_error_message(&err, loc);
                            widgets_done.set_status(&msg);
                            coord_done.toast(&msg);
                            return;
                        }
                    };
                    let key = item.canonical_key.clone();
                    {
                        let mut list = sh_done.library_items.borrow_mut();
                        if !list.iter().any(|it| it.canonical_key == key) {
                            list.insert(0, item);
                        }
                    }
                    *sh_done.selected_key.borrow_mut() = Some(key);
                    chip_done.set(FilterChip::LocalOnly);
                    fav_only_done.set(false);
                    if let Some(type_dd) = widgets_done.type_dd.upgrade() {
                        sup_dd_done.set(true);
                        type_dd.set_selected(1); // LocalOnly
                        sup_dd_done.set(false);
                    }
                    if let Some(fav_btn) = widgets_done.fav_filter_btn.upgrade()
                        && fav_btn.is_active()
                    {
                        fav_btn.set_active(false);
                    }
                    reb_done();
                    sh_done.trigger_outputs_refresh();
                    let result = resp.as_ref().map_or(WallpaperResult::Failed, |r| r.result);
                    if let Some(receipt) = resp {
                        receipt.publish(&sh_done);
                    }
                    let applied = result == WallpaperResult::Accepted;
                    let head = format_import_outcome_message(newly_copied, applied, loc);
                    let msg = if applied {
                        head.to_owned()
                    } else {
                        format!("{} {}", head, selection::label(result, loc))
                    };
                    widgets_done.set_status(&msg);
                    coord_done.toast(&msg);
                },
            );
        });
    });
}
