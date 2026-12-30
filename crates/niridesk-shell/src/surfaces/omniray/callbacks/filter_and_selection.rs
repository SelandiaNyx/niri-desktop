//! Clipboard 2.0 category filter pills and debounced row-selection preview wiring for
//! `omniray/callbacks`.
//!
//! - **What this file owns**: `wire_clipboard_category_filters` and `wire_row_selection_preview`.
//! - **Does NOT own**: Snippet/OCR (`snippet_and_ocr`) or process signaling (`process_signal`).
//! - **Lifecycle safety**: Downgrades all 5 filter pill buttons, `listbox`, `preview_box`, and
//!   `search_entry` inside click, `row_selected`, and `40 ms` debounce closures so neither the
//!   5-way pill bar nor `listbox` retains strong reference cycles.

use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_sys::DesktopAppEntry;
use niridesk_sys::db::ClipboardCategory;

use super::super::input_handlers::should_debounce_preview;
use super::super::list_rendering::{OmniPreviewCtx, populate_omni_listbox, render_preview_pane};
use super::super::query_engine::{
    MAX_DISPLAY_RESULTS, OmniItem, effective_omni_mode, filter_clipboard_summaries,
};
use super::OmniCallbackWiring;
use crate::state::{OmniMode, now_epoch_ms};

pub(super) fn wire_clipboard_category_filters(
    w: &OmniCallbackWiring<'_>,
    preview_ctx_base: &OmniPreviewCtx,
) {
    // Wire Clipboard 2.0 category filter pills (0 DB queries; filters cached summaries in memory)
    let btn_weaks: [glib::WeakRef<gtk4::Button>; 5] =
        w.clip_filter_buttons.each_ref().map(ObjectExt::downgrade);
    for (idx, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
        let cat_cell = Rc::clone(w.clip_category);
        let btns = btn_weaks.clone();
        let cache_rc = Rc::clone(w.clip_summaries_cache);
        let render_key_rc = Rc::clone(w.last_render_key);
        let lb_weak = w.listbox.downgrade();
        let prev_weak = w.preview_box.downgrade();
        let items_c = Rc::clone(w.items);
        let entry_weak = w.search_entry.downgrade();
        let loc_c = Rc::clone(w.locale);
        let tex_c = Rc::clone(w.tex_cache);
        let icons_c = Rc::clone(w.app_icon_cache);
        let rail_c = Rc::clone(w.current_rail_style);
        let armed_c = Rc::clone(w.pending_signal);
        let ocr_busy_c = Rc::clone(w.ocr_busy_clip_id);
        let img_bytes_c = Rc::clone(w.selected_image_bytes);
        let debounce_timer_c = Rc::clone(w.preview_debounce_timer);
        let ctx_c = preview_ctx_base.clone();
        let tx_c = w.ui_tx.clone();
        w.clip_filter_buttons[idx].connect_clicked(move |_| {
            cat_cell.set(cat);
            for (bi, m_cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                if let Some(btn) = btns[bi].upgrade() {
                    if m_cat == cat {
                        btn.add_css_class("active");
                    } else {
                        btn.remove_css_class("active");
                    }
                }
            }
            *render_key_rc.borrow_mut() = None;
            let Some((_, ref cached_rows)) = *cache_rc.borrow() else {
                return;
            };
            let (Some(entry_c), Some(lb_c), Some(prev_c)) =
                (entry_weak.upgrade(), lb_weak.upgrade(), prev_weak.upgrade())
            else {
                return;
            };
            let raw_q = entry_c.text();
            let q_str = raw_q.trim();
            let next_items: Vec<OmniItem> = filter_clipboard_summaries(
                cached_rows,
                q_str,
                cat,
                MAX_DISPLAY_RESULTS,
            )
            .into_iter()
            .map(OmniItem::Clipboard)
            .collect();
            let l = loc_c.get();
            let empty_apps: Vec<DesktopAppEntry> = Vec::new();
            let app_icons = icons_c.borrow();
            populate_omni_listbox(
                &lb_c,
                &next_items,
                &empty_apps,
                &app_icons,
                l,
                now_epoch_ms(),
                armed_c.get(),
                &tx_c,
            );
            *items_c.borrow_mut() = next_items;
            *img_bytes_c.borrow_mut() = None;
            let borrowed = items_c.borrow();
            if let Some(first_row) = lb_c.row_at_index(0) {
                lb_c.select_row(Some(&first_row));
            }
            if let Some(prev_src) = debounce_timer_c.borrow_mut().take() {
                prev_src.remove();
            }
            let mut ctx = ctx_c.clone();
            ctx.current_rail_style = rail_c.get();
            ctx.pending_signal = armed_c.get();
            ctx.ocr_busy_clip_id = ocr_busy_c.get();
            render_preview_pane(
                &prev_c,
                borrowed.first(),
                None,
                OmniMode::Clipboard,
                q_str.is_empty(),
                l,
                &tex_c,
                &app_icons,
                &tx_c,
                &ctx,
            );
        });
    }
}

pub(super) fn wire_row_selection_preview(
    w: &OmniCallbackWiring<'_>,
    preview_ctx_base: &OmniPreviewCtx,
) {
    // Wire row selection -> immediate Live Preview for lightweight items (`>`, Studio settings,
    // apps, windows, calc) so clicking a preview footer button never lags behind selection, and
    // 40ms debounce only for clipboard history payloads/textures.
    let lb_weak = w.listbox.downgrade();
    let items_ref = Rc::clone(w.items);
    let loc_ref = Rc::clone(w.locale);
    let mode_ref = Rc::clone(w.mode);
    let entry_weak = w.search_entry.downgrade();
    let prev_weak = w.preview_box.downgrade();
    let cache_ref = Rc::clone(w.tex_cache);
    let icon_cache_ref = Rc::clone(w.app_icon_cache);
    let timer_slot = Rc::clone(w.preview_debounce_timer);
    let rail_ref = Rc::clone(w.current_rail_style);
    let armed_ref = Rc::clone(w.pending_signal);
    let ocr_busy_ref = Rc::clone(w.ocr_busy_clip_id);
    let img_bytes_ref = Rc::clone(w.selected_image_bytes);
    let ctx_base = preview_ctx_base.clone();
    let processes = Rc::clone(w.processes);
    let tx = w.ui_tx.clone();
    w.listbox.connect_row_selected(move |_, row| {
        if let Some(prev_src) = timer_slot.borrow_mut().take() {
            prev_src.remove();
        }
        let idx = row.and_then(|r| usize::try_from(r.index()).ok());
        let (debounce, selected_img_id) = {
            let borrowed = items_ref.borrow();
            let selected = idx.and_then(|i| borrowed.get(i));
            if let Some(prompt) = armed_ref.get()
                && let Some(item) = selected
                && !matches!(item, OmniItem::Process(p) if p.target == Some(prompt.target))
            {
                armed_ref.set(None);
            }
            let img_id = match selected {
                Some(OmniItem::Clipboard(c)) if c.mime_type.starts_with("image/") => Some(c.id),
                _ => None,
            };
            (should_debounce_preview(selected), img_id)
        };
        if img_bytes_ref
            .borrow()
            .as_ref()
            .is_some_and(|(id, _)| Some(*id) != selected_img_id)
        {
            *img_bytes_ref.borrow_mut() = None;
        }
        if !debounce {
            let (Some(entry_ref), Some(prev_ref)) = (entry_weak.upgrade(), prev_weak.upgrade())
            else {
                return;
            };
            let borrowed = items_ref.borrow();
            let selected = idx.and_then(|i| borrowed.get(i));
            let raw_q = entry_ref.text();
            let trimmed_q = raw_q.trim();
            if let Some(OmniItem::Process(proc)) = selected
                && proc.target.is_some_and(|choice| !processes.current(choice.frame, trimmed_q)) {
                return;
            }
            let eff_mode = effective_omni_mode(mode_ref.get(), trimmed_q);
            let mut ctx = ctx_base.clone();
            ctx.current_rail_style = rail_ref.get();
            ctx.pending_signal = armed_ref.get();
            ctx.ocr_busy_clip_id = ocr_busy_ref.get();
            render_preview_pane(
                &prev_ref,
                selected,
                None,
                eff_mode,
                trimmed_q.is_empty(),
                loc_ref.get(),
                &cache_ref,
                &icon_cache_ref.borrow(),
                &tx,
                &ctx,
            );
            return;
        }
        let lb_c = lb_weak.clone();
        let items_c = Rc::clone(&items_ref);
        let loc_c = Rc::clone(&loc_ref);
        let mode_c = Rc::clone(&mode_ref);
        let entry_c = entry_weak.clone();
        let prev_c = prev_weak.clone();
        let cache_c = Rc::clone(&cache_ref);
        let icons_c = Rc::clone(&icon_cache_ref);
        let timer_c = Rc::clone(&timer_slot);
        let rail_c = Rc::clone(&rail_ref);
        let armed_c = Rc::clone(&armed_ref);
        let ocr_busy_c = Rc::clone(&ocr_busy_ref);
        let img_bytes_c = Rc::clone(&img_bytes_ref);
        let ctx_c = ctx_base.clone();
        let tx_c = tx.clone();
        let src = glib::timeout_add_local_once(Duration::from_millis(40), move || {
            *timer_c.borrow_mut() = None;
            let (Some(lb), Some(entry_r), Some(prev_r)) =
                (lb_c.upgrade(), entry_c.upgrade(), prev_c.upgrade())
            else {
                return;
            };
            let idx = lb
                .selected_row()
                .and_then(|r| usize::try_from(r.index()).ok());
            let borrowed = items_c.borrow();
            let selected = idx.and_then(|i| borrowed.get(i));
            let raw_q = entry_r.text();
            // Only clipboard history schedules a delayed preview. A
            // retired frame must never repaint a later process query.
            if matches!(selected, Some(OmniItem::Process(_))) { return; }
            let trimmed_q = raw_q.trim();
            let eff_mode = effective_omni_mode(mode_c.get(), trimmed_q);
            let mut ctx = ctx_c.clone();
            ctx.current_rail_style = rail_c.get();
            ctx.pending_signal = armed_c.get();
            ctx.ocr_busy_clip_id = ocr_busy_c.get();
            let cached_bytes = match selected {
                Some(OmniItem::Clipboard(c)) => img_bytes_c
                    .borrow()
                    .as_ref()
                    .filter(|(id, _)| *id == c.id)
                    .map(|(_, b)| b.clone()),
                _ => None,
            };
            render_preview_pane(
                &prev_r,
                selected,
                cached_bytes.as_deref(),
                eff_mode,
                trimmed_q.is_empty(),
                loc_c.get(),
                &cache_c,
                &icons_c.borrow(),
                &tx_c,
                &ctx,
            );
        });
        *timer_slot.borrow_mut() = Some(src);
    });
    let timer_destroy = Rc::clone(w.preview_debounce_timer);
    w.listbox.connect_destroy(move |_| {
        let prev = timer_destroy.borrow_mut().take();
        if let Some(src) = prev {
            src.remove();
        }
    });
}
