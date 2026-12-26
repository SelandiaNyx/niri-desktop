//! `"storage-cleaner"` card: symlink-safe `~/.cache/thumbnails` and `~/.local/share/Trash`
//! inspection and user-confirmed cleanup controls.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SafeCacheTarget, clean_user_cache, inspect_user_caches};

use super::mounts_card::{MAX_ERROR_DISPLAY_CHARS, sanitize_display_text};
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_section_card, build_tile_grid,
    confirm_destructive, set_badge_state, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build `"storage-cleaner"` (symlink-safe thumbnail cache & user trash cleaner).
pub(in crate::domains::storage_services) fn build_cleaner_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (clean_card, clean_actions, clean_body) = build_section_card(
        tr(loc, "缓存与回收站清理", "Cache & Trash Cleaner"),
        Some(tr(
            loc,
            "不跟随符号链接安全统计并释放用户缩略图缓存与回收站空间。",
            "Safely measure and reclaim space from user thumbnail cache and trash directories.",
        )),
    );

    let clean_status_badge = gtk4::Label::new(Some(tr(loc, "安全保护已启用", "Symlink-Safe")));
    clean_status_badge.add_css_class("nd-badge");
    clean_status_badge.add_css_class("nd-badge-ok");
    clean_actions.append(&clean_status_badge);

    let clean_grid = build_tile_grid(2);

    let ci = &initial.cache_inspection;
    let thumb_pane = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    thumb_pane.add_css_class("nd-tile");
    let thumb_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    thumb_col.set_hexpand(true);
    let thumb_title = gtk4::Label::new(Some(tr(loc, "缩略图缓存", "Thumbnail Cache")));
    thumb_title.set_tooltip_text(Some("~/.cache/thumbnails"));
    thumb_title.add_css_class("nd-row-title");
    thumb_title.set_halign(gtk4::Align::Start);
    let thumb_sub = gtk4::Label::new(Some(&format_cache_stat(
        ci.thumbnails_bytes,
        ci.thumbnails_files,
        loc,
    )));
    thumb_sub.add_css_class("nd-caption");
    thumb_sub.set_halign(gtk4::Align::Start);
    thumb_col.append(&thumb_title);
    thumb_col.append(&thumb_sub);

    let btn_clean_thumb = gtk4::Button::with_label(tr(loc, "清理缩略图", "Clean Cache"));
    btn_clean_thumb.add_css_class("nd-pill-btn");
    set_pointer(&btn_clean_thumb);
    thumb_pane.append(&thumb_col);
    thumb_pane.append(&btn_clean_thumb);

    let trash_pane = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    trash_pane.add_css_class("nd-tile");
    let trash_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    trash_col.set_hexpand(true);
    let trash_title = gtk4::Label::new(Some(tr(loc, "用户回收站", "Recycle Trash")));
    trash_title.set_tooltip_text(Some("~/.local/share/Trash"));
    trash_title.add_css_class("nd-row-title");
    trash_title.set_halign(gtk4::Align::Start);
    let trash_sub = gtk4::Label::new(Some(&format_cache_stat(
        ci.trash_bytes,
        ci.trash_files,
        loc,
    )));
    trash_sub.add_css_class("nd-caption");
    trash_sub.set_halign(gtk4::Align::Start);
    trash_col.append(&trash_title);
    trash_col.append(&trash_sub);

    let btn_clean_trash = gtk4::Button::with_label(tr(loc, "清空回收站", "Empty Trash"));
    btn_clean_trash.add_css_class("nd-action-danger");
    set_pointer(&btn_clean_trash);
    trash_pane.append(&trash_col);
    trash_pane.append(&btn_clean_trash);

    append_tile_to_grid(&clean_grid, &thumb_pane, 0);
    append_tile_to_grid(&clean_grid, &trash_pane, 0);
    clean_body.append(&clean_grid);

    if runtime.read_only_mode {
        btn_clean_thumb.set_sensitive(false);
        btn_clean_thumb.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        btn_clean_trash.set_sensitive(false);
        btn_clean_trash.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    {
        let rt = runtime.clone();
        let sub_lbl = thumb_sub;
        let badge = clean_status_badge.clone();
        let coord_c = coord.clone();
        btn_clean_thumb.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sub_done = sub_lbl.clone();
            let badge_done = badge.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| {
                        let freed =
                            clean_user_cache(SafeCacheTarget::Thumbnails).map_err(|e| e.to_string())?;
                        let after = inspect_user_caches();
                        Ok::<_, String>((freed, after))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((freed, after)) => {
                            sub_done.set_text(&format_cache_stat(
                                after.thumbnails_bytes,
                                after.thumbnails_files,
                                loc,
                            ));
                            let freed_str = format_bytes_compact(freed);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已释放 {freed_str}"),
                                UiLocale::EnUs => format!("Freed {freed_str}"),
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, &msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let err_disp = sanitize_display_text(&err, MAX_ERROR_DISPLAY_CHARS);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "清理失败", "Clean Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err_disp));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("清理缩略图缓存失败：{err_disp}"),
                                UiLocale::EnUs => format!("Failed cleaning thumbnails: {err_disp}"),
                            });
                        }
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let sub_lbl = trash_sub;
        let badge = clean_status_badge;
        let coord_c = coord.clone();
        btn_clean_trash.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let rt_bg = rt.clone();
            let sub_done = sub_lbl.clone();
            let badge_done = badge.clone();
            let coord_done = coord_c.clone();
            let btn_confirm = btn.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "永久清空用户回收站？", "Empty User Trash Permanently?"),
                tr(
                    loc,
                    "回收站中的所有文件将被永久删除且无法恢复。",
                    "All files currently in user Trash will be permanently deleted and cannot be recovered.",
                ),
                tr(loc, "清空回收站", "Empty Trash"),
                move || {
                    btn_confirm.set_sensitive(false);
                    let btn_fin = btn_confirm.clone();
                    let sub_fin = sub_done.clone();
                    let badge_fin = badge_done.clone();
                    let coord_fin = coord_done.clone();
                    coord_done.spawn_scoped(
                        &rt_bg,
                        async move {
                            tokio::task::spawn_blocking(|| {
                                let freed = clean_user_cache(SafeCacheTarget::Trash)
                                    .map_err(|e| e.to_string())?;
                                let after = inspect_user_caches();
                                Ok::<_, String>((freed, after))
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        },
                        move |res| {
                            btn_fin.set_sensitive(true);
                            match res {
                                Ok((freed, after)) => {
                                    sub_fin.set_text(&format_cache_stat(
                                        after.trash_bytes,
                                        after.trash_files,
                                        loc,
                                    ));
                                    let freed_str = format_bytes_compact(freed);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("已释放 {freed_str}"),
                                        UiLocale::EnUs => format!("Freed {freed_str}"),
                                    };
                                    set_badge_state(&badge_fin, BadgeKind::Ok, &msg);
                                    coord_fin.toast(&msg);
                                }
                                Err(err) => {
                                    let err_disp =
                                        sanitize_display_text(&err, MAX_ERROR_DISPLAY_CHARS);
                                    set_badge_state(
                                        &badge_fin,
                                        BadgeKind::Err,
                                        tr(loc, "清空失败", "Failed"),
                                    );
                                    badge_fin.set_tooltip_text(Some(&err_disp));
                                    coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("清空回收站失败：{err_disp}"),
                                        UiLocale::EnUs => format!("Failed emptying trash: {err_disp}"),
                                    });
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    clean_card
}

pub(in crate::domains::storage_services) fn format_cache_stat(
    bytes: u64,
    files: usize,
    locale: UiLocale,
) -> String {
    let sz = format_bytes_compact(bytes);
    match locale {
        UiLocale::ZhCn => format!("当前占用：{sz}（共 {files} 个文件）"),
        UiLocale::EnUs => {
            let noun = if files == 1 { "file" } else { "files" };
            format!("Size: {sz} ({files} {noun})")
        }
    }
}
