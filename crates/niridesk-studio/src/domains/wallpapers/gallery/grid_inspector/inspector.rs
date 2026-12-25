//! Inspector pane updater closure for `"wallpapers-gallery"`.
//!
//! - **Owns**: [`build_inspector_updater`], refreshing the preview thumbnail, localized title,
//!   badges, metadata, tags, per-wallpaper fit override dropdown, favorite/playlist buttons, and
//!   Scene/Web static preview notice whenever selection or gallery filtering changes.
//! - **Does NOT own**: gallery `FlowBox` construction (`gallery_grid.rs`), thumbnail LRU cache
//!   eviction (`shared.rs`), or fit/apply mutation handlers (`actions_apply.rs`).
//! - **Safety & lifecycle**: zero `unsafe`, zero panicking production paths, advances
//!   `insp_pic_seq` on every refresh so stale async thumbnail callbacks drop cleanly, and
//!   brackets programmatic dropdown selection with `suppress_fit_dd`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperFitMode, WallpaperKind, resolve_effective_fit_mode};

use super::filter_sort::{
    INSPECTOR_TAGS_MAX_CHARS, INSPECTOR_TITLE_MAX_CHARS, format_inspector_meta_text,
    format_inspector_tags_text, key_matches_item, sanitize_inspector_text,
};
use super::super::super::{WallpaperDomainShared, load_thumbnail_async};
use super::super::card_shell::GalleryUi;
use super::super::tile_widget::{
    format_inspector_fit_hint, sync_favorite_button, sync_playlist_button,
};
use crate::i18n_helpers::{
    format_bytes_compact, localize_wallpaper_tags, localize_wallpaper_title,
    wallpaper_aspect_label, wallpaper_kind_label, wallpaper_resolution_label,
    wallpaper_source_label,
};
use crate::runtime::StudioRuntime;

/// Build the closure that synchronizes the right-hand inspector pane with the current selection.
pub(super) fn build_inspector_updater(
    ui: &GalleryUi,
    runtime: &StudioRuntime,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt = runtime.clone();
    let sh = shared.clone();
    let fk_ref = Rc::clone(&ui.filtered_keys);
    let item_fit_choices = ui.item_fit_choices;
    let item_fit_dd_w = ui.item_fit_dd.downgrade();
    let sup_fit_dd = Rc::clone(&ui.suppress_fit_dd);
    let insp_pic_w = ui.insp_pic.downgrade();
    let insp_seq_ref = Rc::clone(&ui.insp_pic_seq);
    let insp_title_w = ui.insp_title.downgrade();
    let insp_badges_w = ui.insp_badges.downgrade();
    let insp_kind_badge_w = ui.insp_kind_badge.downgrade();
    let insp_res_badge_w = ui.insp_res_badge.downgrade();
    let insp_meta_w = ui.insp_meta.downgrade();
    let insp_tags_w = ui.insp_tags.downgrade();
    let insp_fit_hint_w = ui.insp_fit_hint.downgrade();
    let fav_btn_w = ui.fav_btn.downgrade();
    let fav_icon_insp_w = ui.fav_icon.downgrade();
    let pl_btn_insp_w = ui.playlist_btn.downgrade();
    let pl_icon_insp_w = ui.playlist_icon.downgrade();
    let apply_btn_w = ui.apply_wp_btn.downgrade();
    let apply_busy_ref = Rc::clone(&ui.apply_busy);
    let insp_status_w = ui.insp_status.downgrade();
    let last_insp_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    Rc::new(move || {
        let (
            Some(item_fit_dd_w),
            Some(insp_pic),
            Some(insp_title),
            Some(insp_badges),
            Some(insp_kind_badge),
            Some(insp_res_badge),
            Some(insp_meta),
            Some(insp_tags),
            Some(insp_fit_hint),
            Some(fav_btn),
            Some(fav_icon_insp),
            Some(pl_btn_insp),
            Some(pl_icon_insp),
            Some(apply_btn),
            Some(insp_status_ref),
        ) = (
            item_fit_dd_w.upgrade(),
            insp_pic_w.upgrade(),
            insp_title_w.upgrade(),
            insp_badges_w.upgrade(),
            insp_kind_badge_w.upgrade(),
            insp_res_badge_w.upgrade(),
            insp_meta_w.upgrade(),
            insp_tags_w.upgrade(),
            insp_fit_hint_w.upgrade(),
            fav_btn_w.upgrade(),
            fav_icon_insp_w.upgrade(),
            pl_btn_insp_w.upgrade(),
            pl_icon_insp_w.upgrade(),
            apply_btn_w.upgrade(),
            insp_status_w.upgrade(),
        )
        else {
            return;
        };
        // Bump sequence before any early return so in-flight thumbnails from the previous
        // selection never overwrite the cleared or newly selected preview picture.
        let req_seq = insp_seq_ref.get().wrapping_add(1);
        insp_seq_ref.set(req_seq);

        let (item_opt, idx_val, per_override, eff_disp, in_playlist) = {
            let items = sh.library_items.borrow();
            let visible_keys = fk_ref.borrow();
            let sel = sh.selected_key.borrow().clone();
            let found = sel.as_deref().and_then(|k| {
                items.iter().enumerate().find(|(_, it)| {
                    key_matches_item(k, it) && visible_keys.iter().any(|vk| vk == &it.canonical_key)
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
                (None, 0, None, Default::default(), false)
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

        let raw_title = localize_wallpaper_title(&item, idx_val, loc);
        let safe_title = sanitize_inspector_text(&raw_title, INSPECTOR_TITLE_MAX_CHARS);
        let display_title = if safe_title.is_empty() {
            match loc {
                UiLocale::ZhCn => format!("壁纸 #{}", idx_val + 1),
                UiLocale::EnUs => format!("Wallpaper #{}", idx_val + 1),
            }
        } else {
            safe_title
        };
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
        insp_meta.set_text(&format_inspector_meta_text(src_txt, asp_txt, &size_txt, loc));

        let raw_tags = localize_wallpaper_tags(&item.tags, loc);
        let safe_tags = sanitize_inspector_text(&raw_tags, INSPECTOR_TAGS_MAX_CHARS);
        let tags_txt = if safe_tags.is_empty() {
            tr(loc, "无标签", "No Tags")
        } else {
            &safe_tags
        };
        insp_tags.set_text(&format_inspector_tags_text(tags_txt, loc));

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
        if matches!(item.kind, WallpaperKind::Scene | WallpaperKind::Web) {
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
}
