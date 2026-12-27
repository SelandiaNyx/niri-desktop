//! Paginated gallery `FlowBox` rebuilder and cross-subtab refresh hook for
//! `"wallpapers-gallery"`.
//!
//! - **Owns**: [`build_gallery_rebuilder`] (draining stale `Picture` paintables, re-running
//!   `filter_sort`, paginating tiles in chunks of at least 72, wiring click selection) and
//!   [`register_refresh_hook`] (syncing playlist button state and active tile badges from
//!   Sub-tab 3 / Sub-tab 4 edits).
//! - **Does NOT own**: inspector pane layout (`inspector.rs`), library scanning (`rescan.rs`),
//!   or thumbnail LRU cache eviction (`shared.rs::thumb_cache`).
//! - **Safety & lifecycle**: zero `unsafe`, zero panicking production paths, detaches old
//!   paintables and advances `gallery_seq` before inserting new tiles so stale thumbnail decodes
//!   never land on rebuilt widgets, and drops `RefCell` borrows before invoking `update_inspector`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperSource;

use super::filter_sort::{
    filter_and_sort_items, format_empty_gallery_message, format_hero_badge_text,
    format_load_more_label, key_matches_item, resolve_selection_key,
};
use super::super::super::{WallpaperDomainShared, set_flow_children_unfocusable};
use super::super::card_shell::GalleryUi;
use super::super::tile_widget::{
    FilterChip, GalleryTileContext, build_gallery_tile, sync_playlist_button,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::runtime::StudioRuntime;

/// Returns `true` when `raw` contains only whitespace and/or the canonical 17 Bidi/invisible
/// format scalars, matching backend query normalization when choosing empty-state copy.
pub(super) fn is_query_visually_empty(raw: &str) -> bool {
    raw.chars()
        .filter(|ch| !is_bidi_or_invisible_format(*ch))
        .all(char::is_whitespace)
}

/// Build the closure that filters, sorts, paginates, and rebuilds the gallery `FlowBox`.
pub(super) fn build_gallery_rebuilder(
    ui: &GalleryUi,
    runtime: &StudioRuntime,
    shared: &WallpaperDomainShared,
    update_inspector: Rc<dyn Fn()>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt = runtime.clone();
    let sh = shared.clone();
    let fk_ref = Rc::clone(&ui.filtered_keys);
    let tw_ref = Rc::clone(&ui.tile_widgets);
    let pics_ref = Rc::clone(&ui.tile_pics);
    let g_seq_ref = Rc::clone(&ui.gallery_seq);
    let chip_ref = Rc::clone(&ui.active_chip);
    let fav_only_ref = Rc::clone(&ui.favorites_only_filter);
    let limit_ref = Rc::clone(&ui.visible_limit);
    let search_w = ui.search_entry.downgrade();
    let flow_w = ui.flow.downgrade();
    let scroll_w = ui.gallery_scroll.downgrade();
    let empty_w = ui.empty_gallery_box.downgrade();
    let empty_lbl_w = ui.empty_lbl.downgrade();
    let more_btn_w = ui.load_more_btn.downgrade();

    Rc::new(move || {
        let (
            Some(search_w),
            Some(flow_w),
            Some(scroll_w),
            Some(empty_w),
            Some(empty_lbl_w),
            Some(more_btn),
        ) = (
            search_w.upgrade(),
            flow_w.upgrade(),
            scroll_w.upgrade(),
            empty_w.upgrade(),
            empty_lbl_w.upgrade(),
            more_btn_w.upgrade(),
        )
        else {
            return;
        };
        // Release prior tile paintables before destroying FlowBox children and bump the
        // generation counter so stale async thumbnail callbacks exit immediately.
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
        let query = search_w.text().to_string();
        let query_empty = is_query_visually_empty(&query);

        let (
            hero_txt,
            empty_txt,
            total_matched,
            next_sel,
            cur_applied,
            visible_items,
        ) = {
            let items_guard = sh.library_items.borrow();
            let st_guard = sh.wp_state.borrow();
            let local_total = items_guard
                .iter()
                .filter(|i| i.source == WallpaperSource::Local)
                .count();
            let filtered = filter_and_sort_items(&items_guard, chip, fav_only, query, &st_guard);
            let hero_txt = format_hero_badge_text(filtered.len(), items_guard.len(), local_total, loc);
            *fk_ref.borrow_mut() = filtered.iter().map(|i| i.canonical_key.clone()).collect();
            let next_sel = resolve_selection_key(&filtered, sh.selected_key.borrow().as_deref());
            *sh.selected_key.borrow_mut() = next_sel.clone();
            let total_matched = filtered.len();
            let empty_txt = if total_matched == 0 {
                Some(format_empty_gallery_message(
                    chip,
                    st_guard.playlist.items.is_empty(),
                    query_empty,
                    loc,
                ))
            } else {
                None
            };
            let cur_limit = limit_ref.get().max(72);
            let visible_items: Vec<_> = filtered.into_iter().take(cur_limit).cloned().collect();
            let cur_applied = sh.active_applied_key.borrow().clone();
            (hero_txt, empty_txt, total_matched, next_sel, cur_applied, visible_items)
        };

        sh.hero_badge.set_text(&hero_txt);
        if let Some(txt) = empty_txt {
            empty_lbl_w.set_text(txt);
        }
        empty_w.set_visible(total_matched == 0);
        scroll_w.set_visible(total_matched > 0);

        let shown_count = visible_items.len();
        if total_matched > shown_count {
            more_btn.set_label(&format_load_more_label(shown_count, total_matched, loc));
            more_btn.set_visible(true);
        } else {
            more_btn.set_visible(false);
        }

        let tile_ctx = GalleryTileContext {
            runtime: &rt,
            locale: loc,
            seq_guard: Some((Rc::clone(&g_seq_ref), g_seq)),
            thumb_cache: Some(&sh.thumb_cache),
        };
        for (idx, item) in visible_items.iter().enumerate() {
            let is_sel = next_sel.as_deref().is_some_and(|k| key_matches_item(k, item));
            let is_applied = cur_applied
                .as_deref()
                .is_some_and(|k| key_matches_item(k, item));
            let (tile, pic, fav_icon, active_badge) =
                build_gallery_tile(&tile_ctx, item, idx, is_sel, is_applied);
            pics_ref.borrow_mut().push(pic);
            let key = item.canonical_key.clone();
            let sel_c = Rc::clone(&sh.selected_key);
            let tw_c = Rc::downgrade(&tw_ref);
            let upd_c = Rc::downgrade(&update_inspector);

            tile.connect_clicked(move |_| {
                *sel_c.borrow_mut() = Some(key.clone());
                if let Some(tw_map) = tw_c.upgrade() {
                    let buttons: Vec<(String, gtk4::Button)> = tw_map
                        .borrow()
                        .iter()
                        .map(|(k, (b, _, _))| (k.clone(), b.clone()))
                        .collect();
                    for (k, b) in buttons {
                        if k == key {
                            b.add_css_class("selected");
                        } else {
                            b.remove_css_class("selected");
                        }
                    }
                }
                if let Some(upd) = upd_c.upgrade() {
                    upd();
                }
            });

            flow_w.insert(&tile, -1);
            tw_ref
                .borrow_mut()
                .insert(item.canonical_key.clone(), (tile, fav_icon, active_badge));
        }
        set_flow_children_unfocusable(&flow_w);

        update_inspector();
    })
}

/// Register the gallery refresh hook so Sub-tab 3 / Sub-tab 4 edits synchronize cleanly.
pub(super) fn register_refresh_hook(
    ui: &GalleryUi,
    shared: &WallpaperDomainShared,
    rebuild_gallery: Rc<dyn Fn()>,
    loc: UiLocale,
) {
    let sh = Rc::downgrade(&shared.wp_state);
    let sel_key_ref = Rc::downgrade(&shared.selected_key);
    let applied_key_ref = Rc::downgrade(&shared.active_applied_key);
    let chip_ref = Rc::clone(&ui.active_chip);
    let fk_ref = Rc::clone(&ui.filtered_keys);
    let tw_ref = Rc::downgrade(&ui.tile_widgets);
    let reb_weak = Rc::downgrade(&rebuild_gallery);
    let pl_btn_w = ui.playlist_btn.downgrade();
    let pl_icon_w = ui.playlist_icon.downgrade();

    // Hold only Weak handles inside `shared.gallery_refresh_hook` so `shared` cannot form a
    // permanent reference cycle back to `rebuild_gallery` or strongly pin gallery tile widgets.
    shared.set_gallery_refresh_hook(Rc::new(move || {
        if chip_ref.get() == FilterChip::PlaylistOnly {
            if let Some(reb) = reb_weak.upgrade() {
                reb();
            }
            return;
        }
        let (Some(wp_st), Some(sel_rc), Some(app_rc)) =
            (sh.upgrade(), sel_key_ref.upgrade(), applied_key_ref.upgrade())
        else {
            return;
        };
        let (sel_in_pl, applied_key) = {
            let sel = sel_rc.borrow().clone();
            let in_pl = sel
                .as_deref()
                .is_some_and(|k| wp_st.borrow().is_in_playlist(k));
            let app = app_rc.borrow().clone();
            (in_pl, app)
        };
        if !fk_ref.borrow().is_empty()
            && let (Some(pl_btn_c), Some(pl_icon_c)) = (pl_btn_w.upgrade(), pl_icon_w.upgrade())
        {
            sync_playlist_button(&pl_btn_c, &pl_icon_c, sel_in_pl, loc);
        }
        if let Some(tw_map) = tw_ref.upgrade() {
            let tiles: Vec<(String, gtk4::Button, gtk4::Label)> = tw_map
                .borrow()
                .iter()
                .map(|(k, (tile_b, _, badge_lbl))| (k.clone(), tile_b.clone(), badge_lbl.clone()))
                .collect();
            for (k, tile_b, badge_lbl) in tiles {
                let is_cur = applied_key.as_deref() == Some(k.as_str());
                badge_lbl.set_visible(is_cur);
                if is_cur {
                    tile_b.add_css_class("active");
                } else {
                    tile_b.remove_css_class("active");
                }
            }
        }
    }));
}
