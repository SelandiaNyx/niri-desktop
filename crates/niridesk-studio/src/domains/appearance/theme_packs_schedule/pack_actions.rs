//! Async `.ndtheme` quick-save, export, and import button wiring for `theme_packs_schedule`.
//!
//! - **What this file owns**: `wire_pack_export_import_buttons`.
//! - **Main-thread safety**: Prepares/probes `$XDG_DATA_HOME/niridesk/theme-packs/` off the GTK
//!   main thread via `spawn_blocking` before presenting `gtk4::FileDialog`, uses `WeakRef` for
//!   the transient parent window, enforces upfront `read_only_mode` guards, and sanitizes
//!   imported pack names before rendering toast feedback.

use gtk4::prelude::*;
use niridesk_design::{
    default_theme_packs_dir, export_theme_pack, import_theme_pack, snapshot_before_apply,
    theme_pack_slug, tr,
};
use niridesk_ipc::UiLocale;

use super::super::AppearanceSyncHooks;
use super::helpers::{
    apply_imported_pack_to_theme_state, pack_from_active_cfg, sanitize_pack_display_name,
    toast_msg,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_pack_export_import_buttons(
    quick_save_btn: &gtk4::Button,
    export_btn: &gtk4::Button,
    import_btn: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) {
    // Wire Quick Save to default XDG theme-packs directory
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        quick_save_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(dir) = default_theme_packs_dir() else {
                toast_msg(
                    &coord_c,
                    tr(
                        loc,
                        "无法解析用户数据目录",
                        "Could not resolve XDG data directory",
                    )
                    .to_string(),
                    4,
                );
                return;
            };
            let cfg = rt.theme_state.borrow().clone();
            let pack = pack_from_active_cfg(&cfg);
            let filename = format!("{}.ndtheme", theme_pack_slug(&pack.name));
            let target = dir.join(&filename);
            let coord_res = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || export_theme_pack(&pack, &target))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(saved) => toast_msg(
                        &coord_res,
                        match loc {
                            UiLocale::ZhCn => format!("已保存主题包：{}", saved.display()),
                            UiLocale::EnUs => format!("Saved theme pack: {}", saved.display()),
                        },
                        4,
                    ),
                    Err(err) => toast_msg(
                        &coord_res,
                        format!("{}: {err}", tr(loc, "保存主题包失败", "Export failed")),
                        4,
                    ),
                },
            );
        });
    }

    // Wire Export dialog (`FileDialog::save` — prepares initial folder off the GTK main thread)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        export_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let cfg = rt.theme_state.borrow().clone();
            let pack = pack_from_active_cfg(&cfg);
            let initial_name = format!("{}.ndtheme", theme_pack_slug(&pack.name));
            let win_weak = btn
                .root()
                .and_then(|r| r.downcast::<gtk4::Window>().ok())
                .map(|w| w.downgrade());
            let rt_save = rt.clone();
            let coord_open = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        default_theme_packs_dir().filter(|dir| std::fs::create_dir_all(dir).is_ok())
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |initial_dir| {
                    if rt_save.read_only_mode {
                        return;
                    }
                    let mut builder = gtk4::FileDialog::builder()
                        .title(tr(loc, "导出便携主题包", "Export .ndtheme Pack"))
                        .initial_name(&initial_name)
                        .modal(true);
                    if let Some(dir) = initial_dir {
                        builder = builder.initial_folder(&gtk4::gio::File::for_path(dir));
                    }
                    let dialog = builder.build();
                    let win = win_weak.as_ref().and_then(glib::WeakRef::upgrade);
                    let rt_done = rt_save.clone();
                    let coord_res = coord_open.clone();
                    dialog.save(win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                        if rt_done.read_only_mode {
                            return;
                        }
                        if let Ok(file) = res
                            && let Some(path) = file.path()
                        {
                            let pack_bg = pack.clone();
                            let coord_done = coord_res.clone();
                            coord_res.spawn_scoped(
                                &rt_done,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        export_theme_pack(&pack_bg, &path)
                                    })
                                    .await
                                    .map_err(|e| e.to_string())?
                                    .map_err(|e| e.to_string())
                                },
                                move |exp_res| match exp_res {
                                    Ok(saved) => toast_msg(
                                        &coord_done,
                                        match loc {
                                            UiLocale::ZhCn => {
                                                format!("已导出主题包：{}", saved.display())
                                            }
                                            UiLocale::EnUs => {
                                                format!("Exported: {}", saved.display())
                                            }
                                        },
                                        4,
                                    ),
                                    Err(err) => toast_msg(
                                        &coord_done,
                                        format!("{}: {err}", tr(loc, "导出失败", "Export failed")),
                                        4,
                                    ),
                                },
                            );
                        }
                    });
                },
            );
        });
    }

    // Wire Import dialog (`FileDialog::open` — checks folder off-thread, validates, snapshots, applies)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        import_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let win_weak = btn
                .root()
                .and_then(|r| r.downcast::<gtk4::Window>().ok())
                .map(|w| w.downgrade());
            let rt_open = rt.clone();
            let coord_open = coord_c.clone();
            let hooks_open = hooks_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        default_theme_packs_dir().filter(|dir| dir.is_dir())
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |initial_dir| {
                    if rt_open.read_only_mode {
                        return;
                    }
                    let mut builder = gtk4::FileDialog::builder()
                        .title(tr(loc, "导入便携主题包", "Import .ndtheme Pack"))
                        .modal(true);
                    if let Some(dir) = initial_dir {
                        builder = builder.initial_folder(&gtk4::gio::File::for_path(dir));
                    }
                    let filter = gtk4::FileFilter::new();
                    filter.set_name(Some(tr(loc, "便携主题包", "Theme Packs (.ndtheme)")));
                    filter.add_suffix("ndtheme");
                    filter.add_suffix("json");
                    let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
                    filters.append(&filter);
                    builder = builder.filters(&filters);
                    let dialog = builder.build();
                    let win = win_weak.as_ref().and_then(glib::WeakRef::upgrade);
                    let rt_res = rt_open.clone();
                    let coord_res = coord_open.clone();
                    let hooks_res = hooks_open.clone();
                    dialog.open(win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                        if rt_res.read_only_mode {
                            return;
                        }
                        if let Ok(file) = res
                            && let Some(path) = file.path()
                        {
                            let prev_pack = pack_from_active_cfg(&rt_res.theme_state.borrow());
                            let rt_done = rt_res.clone();
                            let coord_done = coord_res.clone();
                            let hooks_done = hooks_res.clone();
                            coord_res.spawn_scoped(
                                &rt_res,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        let pack = import_theme_pack(&path)?;
                                        if let Some(dir) = default_theme_packs_dir() {
                                            let _ = snapshot_before_apply(&dir, &prev_pack);
                                        }
                                        Ok::<_, niridesk_design::ThemePackError>(pack)
                                    })
                                    .await
                                    .map_err(|e| e.to_string())?
                                    .map_err(|e| e.to_string())
                                },
                                move |imp_res| match imp_res {
                                    Ok(pack) => {
                                        {
                                            let mut st = rt_done.theme_state.borrow_mut();
                                            apply_imported_pack_to_theme_state(&mut st, &pack);
                                        }
                                        hooks_done.sync_theme_change(&rt_done, &coord_done, false);
                                        let clean_name = sanitize_pack_display_name(&pack.name);
                                        let shown = if clean_name.is_empty() {
                                            tr(loc, "未命名主题包", "Untitled Pack")
                                        } else {
                                            clean_name.as_str()
                                        };
                                        toast_msg(
                                            &coord_done,
                                            match loc {
                                                UiLocale::ZhCn => {
                                                    format!("已导入并应用：{shown}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Imported & applied: {shown}")
                                                }
                                            },
                                            4,
                                        );
                                    }
                                    Err(err) => toast_msg(
                                        &coord_done,
                                        format!(
                                            "{}: {err}",
                                            tr(loc, "主题包校验失败", "Import rejected")
                                        ),
                                        5,
                                    ),
                                },
                            );
                        }
                    });
                },
            );
        });
    }
}
