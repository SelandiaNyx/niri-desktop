//! Domain 1 Sub-tab 4 — `greetd` Greeter Wallpaper Resolution, Shell Labels & Sync Handlers.
//!
//! - **Owns**: `is_supported_greeter_image_file`, `resolve_active_greeter_wallpaper_image`,
//!   `format_shell_display_label`, `clear_box_children_flow`, and `wire_greeter_wallpaper_sync`.
//! - **Does NOT own**: User account card layout (`user_account_card.rs`) or OS timezone controls
//!   (`timezone_card.rs`, `timezone_controls.rs`).
//! - **Fault-isolation & safety boundaries**: Rejects path traversal in `project.json` `preview`
//!   fields and gates all Polkit writes behind `runtime.read_only_mode`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, UserAccountInfo, WallpaperItem, WallpaperStateFile, probe_user_account_info,
    sync_wallpaper_to_greeter_via_polkit,
};

use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

fn is_supported_greeter_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

pub(in crate::domains::appearance) fn resolve_active_greeter_wallpaper_image(
    state: &WallpaperStateFile,
    library_items: &[WallpaperItem],
) -> Option<PathBuf> {
    let sel = state.selection.as_ref()?;
    let raw_path = sel.path.trim();
    if !raw_path.is_empty() {
        let direct = Path::new(raw_path);
        if is_supported_greeter_image_file(direct) {
            return Some(direct.to_path_buf());
        }
    }

    if let Some(item) = library_items.iter().find(|item| {
        (!raw_path.is_empty() && item.canonical_key == raw_path)
            || (!raw_path.is_empty() && item.media_path == Path::new(raw_path))
    }) && let Some(preview) = item.effective_preview_image()
        && is_supported_greeter_image_file(preview)
    {
        return Some(preview.to_path_buf());
    }

    if let Some(ref fb) = sel.fallback {
        let fb_path = Path::new(fb.trim());
        if is_supported_greeter_image_file(fb_path) {
            return Some(fb_path.to_path_buf());
        }
    }

    if !raw_path.is_empty() {
        let dir = Path::new(raw_path);
        if dir.is_dir() {
            let project_json = dir.join("project.json");
            if let Ok(raw_json) = niridesk_sys::fs_safe::read_string_bounded_strict(
                &project_json,
                512 * 1024,
                false,
            )
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(
                    raw_json.strip_prefix('\u{feff}').unwrap_or(&raw_json),
                )
                && let Some(prev_rel) = val.get("preview").and_then(|v| v.as_str())
            {
                let rel = Path::new(prev_rel.trim());
                if !rel.is_absolute()
                    && !rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    let cand = dir.join(rel);
                    if is_supported_greeter_image_file(&cand) {
                        return Some(cand);
                    }
                }
            }
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.jpeg"] {
                let cand = dir.join(fallback_name);
                if is_supported_greeter_image_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    None
}

pub(super) fn format_shell_display_label(shell_path: &str) -> String {
    let base = Path::new(shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(shell_path);
    match base {
        "fish" => format!("Fish ({shell_path})"),
        "bash" => format!("Bash ({shell_path})"),
        "zsh" => format!("Zsh ({shell_path})"),
        _ => shell_path.to_string(),
    }
}

pub(super) fn clear_box_children_flow(flow: &gtk4::FlowBox) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
}

/// Wire the "Sync Current Wallpaper" and "Choose Image" buttons to Polkit greeter sync.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_greeter_wallpaper_sync(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sync_wp_btn: &gtk4::Button,
    pick_wp_btn: &gtk4::Button,
    status_lbl: &gtk4::Label,
    apply_account_info: &Rc<dyn Fn(&UserAccountInfo)>,
    loc: UiLocale,
) {
    let dispatch_greeter_sync: Rc<dyn Fn(PathBuf, gtk4::Button)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(apply_account_info);

        Rc::new(move |img_path: PathBuf, btn: gtk4::Button| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并同步登录界面壁纸…",
                "Requesting Polkit authentication to sync greeter wallpaper...",
            ));

            let btn_done = btn.downgrade();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let applier_done = Rc::clone(&applier);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = sync_wallpaper_to_greeter_via_polkit(&img_path)
                        .await
                        .map_err(|e| {
                            (
                                matches!(e, SystemOpsError::PermissionDenied(_)),
                                e.to_string(),
                            )
                        });
                    let info = probe_user_account_info().await;
                    (res, info)
                },
                move |(res, info)| {
                    if let Some(btn_done) = btn_done.upgrade() {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                    }
                    applier_done(&info);
                    match res {
                        Ok(target) => {
                            st_done.remove_css_class("error");
                            let target_str = target.display();
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已成功将壁纸同步至 {target_str}")
                                }
                                UiLocale::EnUs => {
                                    format!("Synced greeter wallpaper to {target_str}")
                                }
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，登录界面壁纸未更改。",
                                "Polkit authorization cancelled; greeter wallpaper unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("同步登录壁纸失败：{err}"),
                                UiLocale::EnUs => format!("Failed syncing greeter wallpaper: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let lib_items = initial.wallpaper_library.items.clone();
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        sync_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let items = lib_items.clone();
            let btn_w = btn.downgrade();
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let sync_done = Rc::clone(&sync_fn);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let live_wp_state = WallpaperStateFile::load_default();
                        resolve_active_greeter_wallpaper_image(&live_wp_state, &items)
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |img_opt| {
                    if let Some(img_path) = img_opt {
                        if let Some(btn) = btn_w.upgrade() {
                            sync_done(img_path, btn);
                        }
                    } else {
                        st_done.remove_css_class("error");
                        let msg = tr(
                            loc,
                            "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。",
                            "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually.",
                        );
                        st_done.set_text(msg);
                        coord_done.toast(msg);
                    }
                },
            );
        });
    }

    {
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        pick_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "登录壁纸图片 (PNG / JPG / WEBP)",
                "Greeter Wallpaper Images (PNG / JPG / WEBP)",
            )));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "选择图片作为登录壁纸",
                    "Choose Image for Login Screen",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let btn_w = btn.downgrade();
            let sync_done = Rc::clone(&sync_fn);
            dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                    && let Some(btn) = btn_w.upgrade()
                {
                    sync_done(path, btn);
                }
            });
        });
    }
}
