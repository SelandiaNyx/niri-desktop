//! `Omni-Ray` icon caching, mode transitions, result refresh, and clipboard preview state machine.
//!
//! - **Responsibilities**: Mode switches (`Apps`, `Clipboard`, `Windows`, `Commands`), full
//!   result/preview rendering, clipboard preview updates, and coordinating [`icons`] and
//!   [`async_probes`].
//! - **Explicitly does NOT touch**: Widget construction (`mod.rs`), keyboard dispatch
//!   (`input_handlers.rs`), or fuzzy query ranking (`query_engine/`).
//! - **Lifecycle safety**: Downgrades `list_scroller` and async widget handles so stale callbacks
//!   never retain destroyed widgets.

mod async_probes;
mod icons;

use std::sync::atomic::Ordering;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::MAX_CLIPBOARD_ENTRIES;
use niridesk_sys::apps_and_store::load_snippets;
use niridesk_sys::db::ClipboardCategory;

#[cfg(test)]
pub(super) use icons::enqueue_missing_lazy_icons;

use super::clipboard_ops::MAX_OCR_IMAGE_BYTES;
use super::list_rendering::{populate_omni_listbox, render_preview_pane};
use super::query_engine::{
    OmniItem, PowerPrefix, build_omni_items_with_all, detect_power_prefix, effective_omni_mode,
};
use super::{OmniRaySurface, clipboard_category_label, icon_for_mode};
use crate::state::{OmniMode, ShellModel, now_epoch_ms};
use crate::surfaces::clear_box_children;

/// Clamp a scroll adjustment position cleanly across arbitrary bounds and non-finite inputs.
pub(super) fn clamp_scroll_value(prev: f64, lower: f64, upper: f64, page_size: f64) -> f64 {
    if !prev.is_finite() || !lower.is_finite() || !upper.is_finite() || !page_size.is_finite() {
        return if lower.is_finite() { lower } else { 0.0 };
    }
    let max_v = (upper - page_size).max(lower);
    prev.clamp(lower, max_v)
}

impl OmniRaySurface {
    pub(crate) fn invalidate_render_cache(&self) {
        *self.last_render_key.borrow_mut() = None;
    }

    pub fn clear_transient_caches(&self) {
        self.disarm_sigkill();
        let prev_debounce = self.preview_debounce_timer.borrow_mut().take();
        if let Some(src) = prev_debounce {
            src.remove();
        }
        self.ocr_gen.set(self.ocr_gen.get().wrapping_add(1));
        let next_icon_gen = self.lazy_icon_gen.get().wrapping_add(1).max(1);
        self.lazy_icon_gen.set(next_icon_gen);
        self.lazy_icon_active_gen.set(0);
        self.lazy_icon_queue.borrow_mut().clear();
        self.lazy_icon_queued.borrow_mut().clear();
        self.ocr_busy_clip_id.set(None);
        *self.selected_image_bytes.borrow_mut() = None;
        *self.clip_summaries_cache.borrow_mut() = None;
        self.file_search_gen.fetch_add(1, Ordering::Relaxed);
        *self.last_file_query.borrow_mut() = None;
        self.file_results.borrow_mut().clear();
        self.proc_refresh_gen.fetch_add(1, Ordering::Relaxed);
        self.proc_snapshot_at.set(None);
        self.proc_results.borrow_mut().clear();
        *self.snippets_cache.borrow_mut() = None;
        *self.latest_clipboard_text.borrow_mut() = None;
        self.tex_cache.borrow_mut().entries.clear();
        clear_box_children(&self.preview_box);
        *self.last_render_key.borrow_mut() = None;
    }

    pub fn current_mode(&self) -> OmniMode {
        self.mode.get()
    }

    pub fn set_mode_and_reset_query(&self, new_mode: OmniMode, reset_query: bool) {
        self.mode.set(new_mode);
        self.search_entry
            .set_primary_icon_name(Some(icon_for_mode(new_mode, PowerPrefix::None)));
        for (i, m) in OmniMode::ALL.into_iter().enumerate() {
            if m == new_mode {
                self.mode_buttons[i].add_css_class("active");
            } else {
                self.mode_buttons[i].remove_css_class("active");
            }
        }
        self.clear_clip_btn
            .set_visible(new_mode == OmniMode::Clipboard);
        self.clip_filter_bar
            .set_visible(new_mode == OmniMode::Clipboard);
        if reset_query && new_mode == OmniMode::Clipboard {
            self.clip_category.set(ClipboardCategory::All);
            for (i, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                if cat == ClipboardCategory::All {
                    self.clip_filter_buttons[i].add_css_class("active");
                } else {
                    self.clip_filter_buttons[i].remove_css_class("active");
                }
            }
        }
        if reset_query || new_mode != OmniMode::Clipboard {
            self.disarm_clear_clip();
        }
        if reset_query {
            self.suppress_entry_signal.set(true);
            self.search_entry.set_text("");
            self.suppress_entry_signal.set(false);
        }
        self.grab_initial_focus();
    }

    pub fn set_query(&self, query: &str, model: &ShellModel) {
        self.suppress_entry_signal.set(true);
        self.search_entry.set_text(query);
        self.suppress_entry_signal.set(false);
        self.refresh_results(model);
    }

    /// Switch Omni-Ray straight into the live Windows switcher view and refresh results.
    pub fn open_windows_mode(&self, model: &ShellModel) {
        self.set_mode_and_reset_query(OmniMode::Windows, true);
        self.refresh_results(model);
        self.grab_initial_focus();
    }

    /// Switch Omni-Ray straight into the `>` Command Palette prefix with cursor at end.
    pub fn open_command_palette_mode(&self, model: &ShellModel) {
        self.set_mode_and_reset_query(OmniMode::Apps, false);
        self.set_query("> ", model);
        self.search_entry.set_position(-1);
        self.grab_initial_focus();
    }

    /// Refresh results & preview pane from `ShellModel` according to current `mode`, `locale`, and `search_entry` text.
    pub fn refresh_results(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.current_rail_style.set(model.snapshot.rail_style);

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let query = self.search_entry.text();
        let q_str = query.as_str().trim();
        let active_mode = effective_omni_mode(self.mode.get(), q_str);
        let prefix = detect_power_prefix(active_mode, q_str);

        if prefix != PowerPrefix::Process {
            self.disarm_sigkill();
        }
        if prefix == PowerPrefix::Snippet {
            if self.snippets_cache.borrow().is_none() {
                *self.snippets_cache.borrow_mut() = Some(load_snippets());
            }
            let clip_text = model
                .store
                .search_clipboard_summaries("", 1)
                .ok()
                .and_then(|rows| rows.into_iter().next())
                .and_then(|row| {
                    if row.mime_type.starts_with("text/") {
                        if row.payload_len <= 32 * 1024 {
                            model
                                .store
                                .get_clipboard_payload(row.id)
                                .ok()
                                .flatten()
                                .map(|b| String::from_utf8_lossy(&b).into_owned())
                                .or(row.text_preview)
                        } else {
                            row.text_preview
                        }
                    } else {
                        None
                    }
                });
            *self.latest_clipboard_text.borrow_mut() = clip_text;
        }
        if prefix == PowerPrefix::File {
            self.spawn_file_prefix_scan(q_str);
        } else if self.last_file_query.borrow().is_some() {
            self.file_search_gen.fetch_add(1, Ordering::Relaxed);
            *self.last_file_query.borrow_mut() = None;
            self.file_results.borrow_mut().clear();
        }

        if prefix == PowerPrefix::Process {
            let stale = self
                .proc_snapshot_at
                .get()
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
            if stale {
                self.spawn_process_prefix_scan();
            }
        }

        let clip_cat = self.clip_category.get();
        let chrome_key = (active_mode, prefix, clip_cat, loc, gap);
        if *self.last_ui_chrome_key.borrow() != Some(chrome_key) {
            *self.last_ui_chrome_key.borrow_mut() = Some(chrome_key);
            self.card.set_spacing(gap);
            self.card.set_margin_top(0);
            self.card.set_margin_bottom(0);
            self.card.set_margin_start(0);
            self.card.set_margin_end(0);
            self.split_row.set_spacing(gap);

            self.window.set_title(Some("NiriDesk Omni-Ray"));
            self.search_entry
                .set_primary_icon_name(Some(icon_for_mode(active_mode, prefix)));
            for (i, m) in OmniMode::ALL.into_iter().enumerate() {
                self.mode_buttons[i].set_label(m.label(loc));
                let mode_tip = format!("{} (Ctrl+{})", m.label(loc), i + 1);
                self.mode_buttons[i].set_tooltip_text(Some(&mode_tip));
                if m == active_mode {
                    self.mode_buttons[i].add_css_class("active");
                } else {
                    self.mode_buttons[i].remove_css_class("active");
                }
            }
            self.clip_filter_bar
                .set_visible(active_mode == OmniMode::Clipboard);
            for (i, cat) in ClipboardCategory::ALL.into_iter().enumerate() {
                let lbl = clipboard_category_label(cat, loc);
                self.clip_filter_buttons[i].set_label(lbl);
                self.clip_filter_buttons[i].set_tooltip_text(Some(lbl));
                if cat == clip_cat {
                    self.clip_filter_buttons[i].add_css_class("active");
                } else {
                    self.clip_filter_buttons[i].remove_css_class("active");
                }
            }
            self.hint_label.set_text(if active_mode == OmniMode::Clipboard {
                tr(
                    loc,
                    "Ctrl+P 置顶 · Del 删除 · Enter 自动粘贴 · Shift+Enter 仅复制 · Esc 清空或关闭",
                    "Ctrl+P Pin · Del Delete · Enter Auto-Paste · Shift+Enter Copy · Esc Clear/Close",
                )
            } else {
                tr(
                    loc,
                    "Ctrl+1~4 模式 · > 命令 : 表情 ; 片段 . 文件 ! 进程 · Enter 执行 · Esc 清空或关闭",
                    "Ctrl+1–4 Mode · > Cmd : Emoji ; Snippet . File ! Proc · Enter Run · Esc Clear/Close",
                )
            });
            let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
            self.close_btn.set_tooltip_text(Some(close_tip));
            self.close_btn
                .update_property(&[gtk4::accessible::Property::Label(close_tip)]);
            self.clear_clip_btn
                .set_visible(active_mode == OmniMode::Clipboard);
            if !self.clear_clip_armed.get() {
                self.clear_clip_btn
                    .set_label(tr(loc, "清理未置顶", "Clear Unpinned"));
                let clear_tip = tr(
                    loc,
                    "清理所有未置顶的剪贴板记录",
                    "Clear all unpinned clipboard entries",
                );
                self.clear_clip_btn.set_tooltip_text(Some(clear_tip));
                self.clear_clip_btn
                    .update_property(&[gtk4::accessible::Property::Label(clear_tip)]);
            }
            self.search_entry.set_placeholder_text(Some(if active_mode == OmniMode::Clipboard {
                tr(
                    loc,
                    "按内容或类型筛选剪贴板历史；点击上方标签切换分类",
                    "Filter clipboard history by text or MIME; click pills to switch category",
                )
            } else {
                tr(
                    loc,
                    "搜索应用、设置与算式；前缀 > 命令  : 表情  ; 片段  . 文件  ! 进程",
                    "Search apps, settings, calc; prefixes: > cmds  : emoji  ; snippets  . files  ! proc",
                )
            }));
        }

        let file_gen = self.file_search_gen.load(Ordering::Relaxed);
        let armed_pid = self.sigkill_armed_pid.get();
        let ocr_busy = self.ocr_busy_clip_id.get();
        let next_key = (
            active_mode,
            clip_cat,
            q_str.to_string(),
            model.omni_data_gen,
            loc,
            file_gen,
            armed_pid,
            ocr_busy,
        );
        let prev_key = self.last_render_key.borrow().clone();
        if prev_key.as_ref() == Some(&next_key) {
            if self.listbox.selected_row().is_none()
                && let Some(first_row) = self.listbox.row_at_index(0)
            {
                self.listbox.select_row(Some(&first_row));
            }
            return;
        }
        let preserve_pos = prev_key
            .as_ref()
            .is_some_and(|(m, c, q, _, _, _, _, _)| *m == active_mode && *c == clip_cat && q == q_str);
        let prev_idx = self
            .listbox
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok());
        let prev_clip_id = if preserve_pos && active_mode == OmniMode::Clipboard {
            prev_idx.and_then(|i| match self.items.borrow().get(i) {
                Some(OmniItem::Clipboard(c)) => Some(c.id),
                _ => None,
            })
        } else {
            None
        };
        let prev_scroll = self.list_scroller.vadjustment().value();
        *self.last_render_key.borrow_mut() = Some(next_key);

        // Refresh the lightweight metadata cache ONLY when `model.omni_data_gen` changed so typing
        // and pill clicks in Clipboard mode issue ZERO extra SQLite queries!
        if active_mode == OmniMode::Clipboard {
            let needs_reload = self
                .clip_summaries_cache
                .borrow()
                .as_ref()
                .is_none_or(|(data_gen, _)| *data_gen != model.omni_data_gen);
            if needs_reload {
                let rows = model
                    .store
                    .recent_clipboard_summaries(MAX_CLIPBOARD_ENTRIES)
                    .unwrap_or_default();
                *self.clip_summaries_cache.borrow_mut() = Some((model.omni_data_gen, rows));
            }
        }

        let snippets_borrow = self.snippets_cache.borrow();
        let snippets_slice = snippets_borrow.as_deref().unwrap_or(&[]);
        let file_borrow = self.file_results.borrow();
        let proc_borrow = self.proc_results.borrow();
        let clip_cache_borrow = self.clip_summaries_cache.borrow();
        let cached_clip_slice = clip_cache_borrow
            .as_ref()
            .map(|(_, rows)| rows.as_slice());
        let next_items = build_omni_items_with_all(
            model,
            active_mode,
            q_str,
            snippets_slice,
            &file_borrow,
            &proc_borrow,
            clip_cat,
            cached_clip_slice,
        );
        drop(clip_cache_borrow);
        drop(proc_borrow);
        drop(file_borrow);
        drop(snippets_borrow);
        self.schedule_lazy_icons_for_items(&next_items);
        let now_ms = now_epoch_ms();
        let app_icons = self.app_icon_cache.borrow();
        populate_omni_listbox(
            &self.listbox,
            &next_items,
            &model.desktop_apps,
            &app_icons,
            loc,
            now_ms,
            armed_pid,
            &self.ui_tx,
        );

        *self.items.borrow_mut() = next_items;

        let mut ctx = self.preview_ctx_base.clone();
        ctx.current_rail_style = self.current_rail_style.get();
        ctx.sigkill_armed_pid = armed_pid;
        ctx.ocr_busy_clip_id = ocr_busy;

        let target_idx = if let Some(cid) = prev_clip_id {
            self.items
                .borrow()
                .iter()
                .position(|it| matches!(it, OmniItem::Clipboard(c) if c.id == cid))
                .unwrap_or_else(|| prev_idx.unwrap_or(0))
        } else if preserve_pos {
            prev_idx.unwrap_or(0)
        } else {
            0
        };
        let total = self.items.borrow().len();
        if total > 0 {
            let clamped_idx = target_idx.min(total - 1);
            if let Some(target_row) = self.listbox.row_at_index(clamped_idx as i32) {
                self.listbox.select_row(Some(&target_row));
            }
            if preserve_pos && prev_clip_id.is_none() {
                let sc_weak = self.list_scroller.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(sc) = sc_weak.upgrade() {
                        let adj = sc.vadjustment();
                        adj.set_value(clamp_scroll_value(
                            prev_scroll,
                            adj.lower(),
                            adj.upper(),
                            adj.page_size(),
                        ));
                    }
                });
            }
            if let Some(prev_src) = self.preview_debounce_timer.borrow_mut().take() {
                prev_src.remove();
            }
            let items_b = self.items.borrow();
            let cached_img_bytes = match items_b.get(clamped_idx) {
                Some(OmniItem::Clipboard(c)) => self
                    .selected_image_bytes
                    .borrow()
                    .as_ref()
                    .filter(|(id, _)| *id == c.id)
                    .map(|(_, b)| b.clone()),
                _ => None,
            };
            render_preview_pane(
                &self.preview_box,
                items_b.get(clamped_idx),
                None,
                cached_img_bytes.as_deref(),
                active_mode,
                q_str.is_empty(),
                loc,
                &self.tex_cache,
                &app_icons,
                &self.ui_tx,
                &ctx,
            );
        } else {
            *self.selected_image_bytes.borrow_mut() = None;
            if let Some(prev_src) = self.preview_debounce_timer.borrow_mut().take() {
                prev_src.remove();
            }
            render_preview_pane(
                &self.preview_box,
                None,
                None,
                None,
                active_mode,
                q_str.is_empty(),
                loc,
                &self.tex_cache,
                &app_icons,
                &self.ui_tx,
                &ctx,
            );
        }
    }

    pub fn apply_loaded_clipboard_preview(&self, row_id: i64, payload: &[u8], model: &ShellModel) {
        let loc = model.locale();
        let idx = self
            .listbox
            .selected_row()
            .and_then(|r| usize::try_from(r.index()).ok());
        let items_b = self.items.borrow();
        let Some(selected @ OmniItem::Clipboard(clip)) = idx.and_then(|i| items_b.get(i)) else {
            return;
        };
        if clip.id != row_id {
            return;
        }
        if clip.mime_type.starts_with("image/") && payload.len() <= MAX_OCR_IMAGE_BYTES {
            *self.selected_image_bytes.borrow_mut() = Some((row_id, payload.to_vec()));
        }
        let q_empty = self.search_entry.text().trim().is_empty();
        let eff_mode = effective_omni_mode(self.mode.get(), self.search_entry.text().trim());
        let mut ctx = self.preview_ctx_base.clone();
        ctx.current_rail_style = self.current_rail_style.get();
        ctx.sigkill_armed_pid = self.sigkill_armed_pid.get();
        ctx.ocr_busy_clip_id = self.ocr_busy_clip_id.get();
        render_preview_pane(
            &self.preview_box,
            Some(selected),
            None,
            Some(payload),
            eff_mode,
            q_empty,
            loc,
            &self.tex_cache,
            &self.app_icon_cache.borrow(),
            &self.ui_tx,
            &ctx,
        );
    }
}
